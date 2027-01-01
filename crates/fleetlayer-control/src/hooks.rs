//! The webhook receiver, on its own listener so only it needs to face the internet (behind a Cloudflare Tunnel or
//! similar, for a self-hosted control plane). `POST /hooks/<endpoint id>/<secret>` turns the request into an event
//! on the endpoint's channel. It answers 200 whatever happens next, so a sender's own failure alerts don't pile up; a
//! wrong ID or secret is a 404, and a delivery without a signature that verifies (when the endpoint has a signing
//! secret) is a 401. The readers: GitHub's, Alertmanager's and the generic one here, Sentry's and CircleCI's in
//! `readers.rs`; an endpoint's filters and templates in `endpoint_config.rs`.
//!
//! GitHub workflow runs also match subscriptions to their commit (`<owner/repo>@<sha>`), besides their branch, so the
//! session that pushed a commit to a shared branch hears its own results. The runs of each commit are tracked for a
//! day: a commit subscription ends once none of its runs is pending, and one made after a run completed is sent that
//! result straight away. Each has a deadline: with no result by then (a delivery GitHub couldn't make and won't
//! retry), its session is told so and it ends.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use fleetlayer_protocol::ext::Event;
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::App;
use crate::db::{self, CommitRun, Subscription};
use crate::readers::{self, Reader, header};

#[path = "hooks_circleci.rs"]
mod circleci;

#[path = "hooks_holds.rs"]
mod holds;

#[path = "hooks_queue.rs"]
mod queue;

#[path = "hooks_replays.rs"]
mod replays;

const MAX_BODY: usize = 256 * 1024;
/// Events from one endpoint in a minute before the rest are dropped (a sender in a loop).
const PER_MINUTE: usize = 120;
/// The same for an endpoint whose deliveries are signed, which only its sender can make: one GitHub organisation's
/// webhook sent 314 in a minute on 7 Dec 2026 (sc-10651), and the 120 dropped a CI run's `requested`.
const SIGNED_PER_MINUTE: usize = 2000;
/// Parsers running at once on one node, and the deliveries one endpoint keeps waiting; past that the
/// generic reader stands in, so a burst can't start dozens of processes on a small node. Each endpoint's deliveries are
/// parsed one at a time, in the order they came: an alert and its recovery mustn't swap.
const PARSERS_AT_ONCE: usize = 4;
const PARSERS_WAITING: usize = 16;
/// How long the control plane waits for a node's answer to `link/parse` (the node stops a parser after 10 s).
const PARSE_WAIT: std::time::Duration = std::time::Duration::from_secs(20);

#[derive(Default)]
pub struct Limits {
    recent: Mutex<HashMap<String, Vec<Instant>>>,
    /// Held while a workflow run is recorded and delivered, or a commit subscription made: a subscription must not end
    /// between another run's delivery and its record.
    commits: Mutex<()>,
    /// The commits whose approval check waits for `commits`, and the places for each endpoint's deliveries.
    holds: holds::Waiting,
    handling: queue::Handling,
    /// Each endpoint's line of deliveries for its parser, read by one task in order.
    parse_queues: std::sync::Mutex<HashMap<String, tokio::sync::mpsc::Sender<Box<ParseJob>>>>,
    /// Parsers running now, per node: a node that hangs holds only its own slots, never other nodes' endpoints'.
    parsing: std::sync::Mutex<HashMap<(String, String), Arc<tokio::sync::Semaphore>>>,
    /// Standard Webhooks ids taken while their signatures could still verify (ten minutes), so a captured delivery can't be replayed.
    replays: replays::Seen,
}

/// One delivery for an endpoint's parser.
struct ParseJob {
    app: Arc<App>,
    tenant: String,
    endpoint: db::Endpoint,
    node: String,
    req: fleetlayer_protocol::link::ParseRequest,
    /// The sender's own repeat key, if it gave one, for the event that stands in when the parser fails.
    repeat_key: Option<String>,
    secret: String,
}

impl Limits {
    fn parsing(&self, tenant: &str, node: &str) -> Arc<tokio::sync::Semaphore> {
        self.parsing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry((tenant.to_string(), node.to_string()))
            .or_insert_with(|| Arc::new(tokio::sync::Semaphore::new(PARSERS_AT_ONCE)))
            .clone()
    }

    /// Put a delivery in its endpoint's line, started the first time; given back when the line is full.
    fn enqueue(&self, job: Box<ParseJob>) -> Result<(), Box<ParseJob>> {
        let mut queues = self.parse_queues.lock().unwrap_or_else(|e| e.into_inner());
        let id = job.endpoint.id.clone();
        let tx = match queues.get(&id).filter(|tx| !tx.is_closed()) {
            Some(tx) => tx.clone(),
            None => {
                let (tx, mut rx) = tokio::sync::mpsc::channel::<Box<ParseJob>>(PARSERS_WAITING);
                tokio::spawn(async move {
                    while let Some(job) = rx.recv().await {
                        parse_and_publish(*job).await;
                    }
                });
                queues.insert(id, tx.clone());
                tx
            }
        };
        tx.try_send(job).map_err(|e| match e {
            tokio::sync::mpsc::error::TrySendError::Full(j) | tokio::sync::mpsc::error::TrySendError::Closed(j) => j,
        })
    }
}

impl Limits {
    async fn allow(&self, id: &str, per_minute: usize) -> bool {
        let mut recent = self.recent.lock().await;
        let hits = recent.entry(id.to_string()).or_default();
        let now = Instant::now();
        hits.retain(|t| now.duration_since(*t).as_secs() < 60);
        if hits.len() >= per_minute {
            return false;
        }
        hits.push(now);
        true
    }
}

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/hooks/{id}/{secret}", post(receive))
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .fallback(|| async { StatusCode::NOT_FOUND })
        .layer(axum::middleware::from_fn(fleetlayer_web::style_errors))
        .with_state(app)
}

/// How long a delivery waits for the database to find its endpoint: well inside GitHub's 10 s, after which it gives up
/// and the delivery counts as failed whatever comes back.
const HOOK_DB_WAIT: std::time::Duration =
    if cfg!(test) { std::time::Duration::from_millis(200) } else { std::time::Duration::from_secs(5) };

/// The answer to a delivery that couldn't be taken for now: 503, saying why, with a time to try again.
fn busy(why: &str) -> Response {
    let text = format!("The control plane couldn't take this delivery now: {why}. Send it again in a minute.\n");
    (StatusCode::SERVICE_UNAVAILABLE, [(axum::http::header::RETRY_AFTER, "60")], text).into_response()
}

async fn receive(
    State(app): State<Arc<App>>,
    Path((id, secret)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    // A database too busy to answer in time is a 503 the sender sees, with why, not an empty error or a 200 that loses
    // the delivery: senders that retry do so, and GitHub's failed deliveries are sent again (sc-10629: a 10.5 s wait for
    // a connection, past GitHub's own 10 s, came back as empty 500s).
    let (tenant, endpoint) = match tokio::time::timeout(HOOK_DB_WAIT, db::endpoint_for(&app.db, &id, &secret)).await {
        Ok(Ok(Some(e))) => e,
        Ok(Ok(None)) => return StatusCode::NOT_FOUND.into_response(),
        Ok(Err(e)) => {
            tracing::error!("looking up endpoint {id}: {e}");
            return busy("its database answered with an error");
        }
        Err(_) => {
            tracing::warn!("looking up endpoint {id}: no database connection within {}s", HOOK_DB_WAIT.as_secs());
            return busy("its database was too busy to answer in time");
        }
    };
    // An endpoint with a signing secret takes only deliveries signed with it, by the sender its reader reads.
    if let Some(signing) = &endpoint.signing_secret
        && !readers::signature_ok(signing, endpoint.config.reader, &headers, &body)
    {
        tracing::warn!(
            endpoint = %endpoint.label,
            "a delivery without a signature that verifies (senders that sign: {}); refused",
            readers::signing_senders()
        );
        return StatusCode::UNAUTHORIZED.into_response();
    }
    // A Standard Webhooks delivery taken already is answered and dropped: its signature is good for five minutes, and
    // whoever captured it could send it again (sc-12459). Only a signed one's id counts, or anyone could block an id.
    let replay_id = endpoint
        .signing_secret
        .as_deref()
        .and_then(|s| readers::standard_webhook_id(s, endpoint.config.reader, &headers, &body));
    if let Some(wid) = &replay_id
        && app.hook_limits.replays.repeat(&id, wid, Instant::now())
    {
        tracing::info!(endpoint = %endpoint.label, webhook_id = %wid, "a delivery taken already; dropped");
        return StatusCode::OK.into_response();
    }
    // A signed delivery comes from its sender. A CI run's own event from one is never dropped: a commit's
    // subscriptions count its runs from them, and a lost `requested` ends one early (sc-10651).
    let signed = endpoint.signing_secret.is_some();
    let run_event = header(&headers, "x-github-event") == Some("workflow_run")
        || header(&headers, "circleci-event-type") == Some("workflow-completed");
    let limit = if signed { SIGNED_PER_MINUTE } else { PER_MINUTE };
    if !(signed && run_event) && !app.hook_limits.allow(&id, limit).await {
        tracing::warn!(endpoint = %endpoint.label, "more than {limit} events in a minute; dropping");
        return StatusCode::OK.into_response();
    }
    // Bookkeeping: never what the sender waits for.
    tokio::spawn({
        let (db, id) = (app.db.clone(), id.clone());
        async move {
            let _ = db::endpoint_hit(&db, &id).await;
        }
    });
    // An agent-written parser reads it on its node, after the sender has its answer: a parser may take seconds, and
    // senders give up and retry (GitHub after 10).
    if let Some(parser) = endpoint.config.parser.clone() {
        let json: Option<Value> = serde_json::from_slice(&body).ok();
        if !endpoint.config.keeps(json.as_ref()) {
            return StatusCode::OK.into_response();
        }
        let req = parse_request(&endpoint, &headers, &query, &body, json, &secret);
        let repeat_key = generic_event(&endpoint.channel, &headers, &query, &body).dedupe_key;
        let job = Box::new(ParseJob { app: app.clone(), tenant, endpoint, node: parser.node, req, repeat_key, secret });
        if let Err(job) = app.hook_limits.enqueue(job) {
            let why = format!("more than {PARSERS_WAITING} deliveries were waiting for it");
            tokio::spawn(async move { publish_parsed(*job, Err(why)).await });
        }
        return StatusCode::OK.into_response();
    }
    let place = app.hook_limits.handling.take(&id);
    if place.is_none() && !(signed && queue::always_taken(&headers)) {
        let (n, kind) = (queue::HANDLING_PER_ENDPOINT, queue::kind(&headers));
        let delivery = header(&headers, "x-github-delivery").unwrap_or("none");
        tracing::warn!(endpoint = %endpoint.label, %kind, %delivery, "{n} deliveries still being handled; refused with a 503");
        if let Some(wid) = &replay_id {
            app.hook_limits.replays.forget(&id, wid);
        }
        return busy("too many of this endpoint's deliveries were still being handled");
    }
    let running = circleci::job_delivery(&endpoint, &headers, &query, &body);
    let events = read(&endpoint, &headers, &query, &body);
    let source = format!("{} webhook", endpoint.label);
    // Deliver in the background, in order: the sender gets its 200 at once.
    tokio::spawn(async move {
        let _place = place;
        circleci::record_running(&app, &tenant, &endpoint.channel, running.as_ref()).await;
        for mut event in events {
            // A payload can carry the endpoint's own URL (GitHub's ping has it in hook.config.url): its path holds
            // the secret, which must never reach a session.
            redact_event(&mut event, &secret);
            handle(app.clone(), tenant.clone(), endpoint.clone(), event, source.clone()).await;
        }
    });
    StatusCode::OK.into_response()
}

/// Read a delivery as events: by the endpoint's reader, or the one its headers and shape call for; only when it passes
/// the endpoint's filters; with its templates applied. A CircleCI endpoint with no filter of its own passes on only
/// failures (and pings), unless it delivers every action.
pub fn read(endpoint: &db::Endpoint, headers: &HeaderMap, query: &HashMap<String, String>, body: &[u8]) -> Vec<Event> {
    let config = &endpoint.config;
    let reader = config.reader.unwrap_or_else(|| Reader::detect(headers, query, body));
    let json: Option<Value> = serde_json::from_slice(body).ok();
    if !config.keeps(json.as_ref()) {
        return vec![];
    }
    let ch = endpoint.channel.as_str();
    let read = match reader {
        Reader::Alertmanager => alertmanager_events(ch, query, body, true),
        Reader::Sentry => readers::sentry_events(ch, headers, query, body),
        Reader::Circleci => readers::circleci_events(ch, headers, query, body),
        Reader::Postmark => readers::postmark_events(ch, body),
        Reader::Visualci => readers::visualci_events(ch, headers, query, body),
        Reader::Github => Some(vec![to_event(ch, headers, query, body)]),
        Reader::Generic => Some(vec![generic_event(ch, headers, query, body)]),
    };
    let mut events = read.unwrap_or_else(|| vec![generic_event(ch, headers, query, body)]);
    if reader == Reader::Circleci && config.filters.is_empty() && !endpoint.all_actions {
        events.retain(|e| !e.kind.starts_with("circleci.") || readers::circleci_default_keep(e));
    }
    // Alertmanager's batch is one event per alert: its filters and templates read each alert, so one alert's key
    // doesn't drop the rest and each gets its own subject.
    let per_alert = |e: &Event| e.kind == "alertmanager.alert";
    events.retain(|e| !per_alert(e) || config.keeps(Some(&e.body)));
    for e in &mut events {
        // Two Sentry endpoints on one channel never take each other's issue for a repeat.
        if e.kind.starts_with("sentry.")
            && let Some(k) = &mut e.dedupe_key
        {
            *k = format!("{}:{k}", endpoint.id);
        }
        let from = if per_alert(e) { Some(e.body.clone()) } else { json.clone() };
        config.apply(&endpoint.id, from.as_ref(), e);
    }
    events
}

/// What a parser reads: the delivery without the headers that carry credentials, and without the endpoint's path
/// secret wherever the sender echoed it.
fn parse_request(
    endpoint: &db::Endpoint,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
    body: &[u8],
    json: Option<Value>,
    secret: &str,
) -> fleetlayer_protocol::link::ParseRequest {
    let headers = headers
        .iter()
        .filter(|(k, _)| !matches!(k.as_str(), "authorization" | "cookie" | "proxy-authorization"))
        .filter_map(|(k, v)| Some((k.as_str().to_ascii_lowercase(), v.to_str().ok()?.to_string())))
        .collect();
    let mut body = json.unwrap_or_else(|| Value::String(String::from_utf8_lossy(body).into_owned()));
    redact_value(&mut body, secret);
    fleetlayer_protocol::link::ParseRequest {
        endpoint: fleetlayer_protocol::link::ParseEndpoint {
            id: endpoint.id.clone(),
            label: endpoint.label.clone(),
            channel: endpoint.channel.clone(),
        },
        headers,
        query: query.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        body,
        received_at: jiff::Timestamp::now().to_string(),
    }
}

/// Ask the node that holds an endpoint's parser to read one delivery: its events, or why it couldn't.
async fn run_parser(job: &ParseJob) -> Result<Vec<fleetlayer_protocol::link::ParsedEvent>, String> {
    let slots = job.app.hook_limits.parsing(&job.tenant, &job.node);
    let _running = slots.acquire().await.map_err(|e| e.to_string())?;
    let node = &job.node;
    let peer = job.app.links.peer(&job.tenant, node).await.ok_or_else(|| format!("its node {node} isn't linked"))?;
    let r: fleetlayer_protocol::link::ParseResult = peer
        .request_within(fleetlayer_protocol::link::method::PARSE, &job.req, PARSE_WAIT)
        .await
        .map_err(|e| e.message.trim_start_matches("the parser failed: ").to_string())?;
    if r.events.len() > fleetlayer_protocol::link::PARSED_EVENTS_MAX {
        return Err("it printed too many events".into());
    }
    // The node checked them, but it's checked here too: the control plane takes nothing on trust from a node.
    if let Some(p) = r.events.iter().find_map(|e| e.problem()) {
        return Err(format!("an event it printed is refused: {p}"));
    }
    Ok(r.events)
}

/// Read a delivery with the endpoint's parser and publish what it printed.
async fn parse_and_publish(job: ParseJob) {
    let outcome = run_parser(&job).await;
    publish_parsed(job, outcome).await;
}

/// Publish what a parser printed, or when it failed, an event that says so: a fixed summary, kind and subject, never
/// anything from the delivery (raw payloads reach subscribers only through a parser), with the sender's repeat key
/// made the endpoint's so its retry isn't a second alert.
async fn publish_parsed(job: ParseJob, outcome: Result<Vec<fleetlayer_protocol::link::ParsedEvent>, String>) {
    let ParseJob { app, tenant, endpoint, node, repeat_key, secret, .. } = job;
    let counted = outcome.as_ref().map(Vec::len).map_err(String::as_str);
    if let Err(e) = db::parser_ran(&app.db, &endpoint.id, counted).await {
        tracing::warn!(endpoint = %endpoint.label, "recording what the parser did: {e}");
    }
    let (events, source) = match outcome {
        Ok(parsed) => (
            parsed.into_iter().map(|p| parsed_event(&endpoint, p)).collect::<Vec<_>>(),
            format!("{} webhook (parser on {node})", endpoint.label),
        ),
        Err(e) => {
            tracing::warn!(endpoint = %endpoint.label, %node, "the parser failed: {e}");
            (vec![parser_failed_event(&endpoint, &node, &e, repeat_key)], format!("{} webhook", endpoint.label))
        }
    };
    for mut event in events {
        redact_event(&mut event, &secret);
        handle(app.clone(), tenant.clone(), endpoint.clone(), event, source.clone()).await;
    }
}

/// The event that stands in for a delivery its parser failed on.
fn parser_failed_event(endpoint: &db::Endpoint, node: &str, error: &str, repeat_key: Option<String>) -> Event {
    let summary = format!("{}: a delivery came in, and its parser on {node} failed: {error}", endpoint.label);
    let summary = if summary.chars().count() > 1000 {
        format!("{}…", summary.chars().take(999).collect::<String>())
    } else {
        summary
    };
    Event {
        channel: endpoint.channel.clone(),
        kind: "webhook.parser_failed".into(),
        subject: Some(endpoint.label.clone()),
        at: jiff::Timestamp::now(),
        dedupe_key: repeat_key.map(|k| format!("{}:{k}", endpoint.id)),
        summary,
        body: json!({"parserError": error, "parserNode": node}),
    }
}

/// A parser's event as the endpoint's: on its channel whatever the parser wanted, its repeat key the endpoint's.
fn parsed_event(endpoint: &db::Endpoint, p: fleetlayer_protocol::link::ParsedEvent) -> Event {
    Event {
        channel: endpoint.channel.clone(),
        kind: p.kind.unwrap_or_else(|| "webhook".into()),
        subject: p.subject,
        at: jiff::Timestamp::now(),
        dedupe_key: p.repeat_key.map(|k| format!("{}:{k}", endpoint.id)),
        summary: p.summary.split_whitespace().collect::<Vec<_>>().join(" "),
        body: p.body.unwrap_or(Value::Null),
    }
}

async fn handle(app: Arc<App>, tenant: String, endpoint: db::Endpoint, event: Event, source: String) {
    // An endpoint made before these channels were the control plane's own can't publish there.
    if let Err(e) = crate::route::outside_publish_allowed(&event.channel) {
        tracing::warn!(endpoint = %endpoint.id, "dropped a webhook: {}", e.message);
        return;
    }
    // Any delivery naming a repository shows its webhook works: whatever "nothing delivered" problem it had is over
    // (a repository whose CI isn't GitHub Actions sends pull requests and check suites, never a workflow run).
    let named = ["repository", "project"].iter().find_map(|k| event.body.get(*k).and_then(Value::as_str));
    if let Some(repo) = named
        && let Err(e) = db::clear_delivery_misses(&app.db, &tenant, &endpoint.channel, repo).await
    {
        tracing::warn!("clearing {repo}'s missed deliveries: {e}");
    }
    let Some(run) = commit_run(&event) else {
        // A CircleCI job on hold or passed: stored first, then read with the commit's other statuses (sc-12570).
        let hold = holds::status_of(&event);
        publish_other(&app, &tenant, event, &source).await;
        if let Some((repo, sha)) = hold {
            holds::tell_green_at_hold(&app, &tenant, &endpoint.channel, &repo, &sha).await;
        }
        return;
    };
    let channel = endpoint.channel.as_str();
    let commit = format!("{}@{}", run.repo, run.sha);
    // Its commit's subscribers, and the whole repository's.
    let reaches = [commit.clone(), run.repo.clone()];
    let circleci = event.kind.starts_with("circleci.");
    // A CircleCI setup workflow's success leaves its pipeline pending until the workflows it continued into report.
    let continued = circleci::continuation(&event);
    let _one_at_a_time = app.hook_limits.commits.lock().await;
    if let Err(e) = db::prune_commits(&app.db).await {
        tracing::warn!("forgetting old workflow runs: {e}");
    }
    if run.status != "completed" {
        if let Err(e) = db::record_run(&app.db, &tenant, channel, &run, None).await {
            tracing::warn!("recording a workflow run: {e}");
        }
        // A run starting (a re-run too) gives the commit's subscriptions their whole time again.
        if let Err(e) = db::extend_commit_deadlines(&app.db, &tenant, channel, &commit).await {
            tracing::warn!("moving on the deadlines of {commit}: {e}");
        }
        if endpoint.all_actions
            && let Err(e) = crate::route::publish_matching(&app, &tenant, event, &source, &reaches).await
        {
            tracing::warn!("publishing a webhook event: {e}");
        }
        return;
    }
    // A result nobody waits for and the fallback doesn't take (a success, another branch's) is only stored, for a
    // subscription that comes later.
    let published = if !fallback_takes(&event) && !heard(&app, &tenant, &event, &reaches).await {
        db::add_event(&app.db, &tenant, &event, &source).await.map(|id| (id, vec![])).map_err(|e| e.to_string())
    } else {
        crate::route::publish_matching(&app, &tenant, event, &source, &reaches)
            .await
            .map(|(id, r)| (id, r.deliveries.into_iter().filter(|d| !d.ok).map(|d| d.target).collect::<Vec<_>>()))
            .map_err(|e| e.to_string())
    };
    // The targets this result didn't reach (offline, or the control plane restarting): their subscriptions stay, and
    // the deadline loop tries the result again ([`expire_commit_subscriptions`]).
    let (id, missed) = match published {
        Ok((Some(id), missed)) => (id, missed),
        Ok((None, _)) => return,
        Err(e) => {
            tracing::warn!("publishing a webhook event: {e}");
            return;
        }
    };
    let ended = async {
        db::record_run(&app.db, &tenant, channel, &run, Some(id)).await?;
        if let Some(c) = &continued {
            db::record_run(&app.db, &tenant, channel, c, None).await?;
            if c.status != "completed" {
                // The setup's result starts the continued workflows: the subscriptions wait their whole time again.
                db::extend_commit_deadlines(&app.db, &tenant, channel, &commit).await?;
            }
        }
        let (pending, done) = db::commit_state(&app.db, &tenant, channel, &run.repo, &run.sha).await?;
        if circleci && pending.is_empty() {
            // Another workflow of the pipeline may still come: wait a little, then end quietly.
            let at = db::now_ms() + CIRCLECI_SETTLE_SECS * 1000;
            db::set_commit_deadlines(&app.db, &tenant, channel, &commit, at).await?;
            Ok(vec![])
        } else if pending.is_empty() {
            // Those that gather their results hear the summary; one that couldn't be told stays, to try again. A
            // missed failure needs no retry there: the summary names it.
            let (gathers, untold) =
                crate::commit_summary::send(&app, &tenant, channel, &run.repo, &run.sha, &done).await?;
            let keep: Vec<String> = missed.into_iter().filter(|t| !gathers.contains(t)).chain(untold).collect();
            let retry_at = db::now_ms() + COMMIT_RETRY_SECS * 1000;
            db::end_commit_subscriptions(&app.db, &tenant, channel, &commit, &keep, retry_at).await
        } else {
            Ok(vec![])
        }
    };
    match ended.await {
        Ok(targets) if !targets.is_empty() => {
            tracing::info!(%commit, ?targets, "every run of the commit completed; its subscriptions ended");
        }
        Ok(_) => {}
        Err(e) => tracing::warn!("tracking the runs of {commit}: {e}"),
    }
}

/// Conclusions of a workflow run (GitHub's) that the fallback is told of. `cancelled` isn't one: on the default
/// branch it's usually a newer push that took over.
pub const FAILED_RUN: &[&str] = &["failure", "timed_out", "startup_failure"];

/// Whether a channel's fallback session takes `e` when nobody subscribed to it: CI that failed on the repository's
/// default branch (a GitHub workflow run, a CircleCI workflow or job), and any event that isn't GitHub's or CircleCI's
/// (an alert, a monitor's message). Not a success, another branch's result, a pull request, review, comment, issue or
/// check suite (for GitHub Actions it repeats the runs), or a ping: those reach only who subscribed or watches.
pub fn fallback_takes(e: &Event) -> bool {
    let b = &e.body;
    let s = |k: &str| b.get(k).and_then(Value::as_str);
    let default_branch = |branch: Option<&str>| match (branch, s("defaultBranch")) {
        (Some(br), Some(d)) => br == d,
        (Some(br), None) => br == "main" || br == "master",
        _ => false,
    };
    if e.kind.ends_with(".ping") {
        return false;
    }
    if e.kind == "github.workflow_run" {
        return s("action") == Some("completed")
            && s("conclusion").is_some_and(|c| FAILED_RUN.contains(&c))
            && default_branch(s("branch"));
    }
    if e.kind.starts_with("circleci.") {
        return s("status").is_some_and(|st| readers::CIRCLECI_FAILURES.contains(&st)) && default_branch(s("branch"));
    }
    !e.kind.starts_with("github.")
}

/// Whether anyone hears `e` without the fallback: a subscription to its subject or one of `also`, or a watch.
async fn heard(app: &App, tenant: &str, e: &Event, also: &[String]) -> bool {
    let mut subjects: Vec<&str> = e.subject.iter().map(String::as_str).collect();
    subjects.extend(also.iter().map(String::as_str));
    let subscribed = match db::matched_any(&app.db, tenant, e, &subjects).await {
        Ok(m) => !crate::route::still_granted(app, tenant, &e.channel, m).await.is_empty(),
        Err(err) => {
            tracing::warn!("finding a webhook event's subscribers: {err}");
            true
        }
    };
    subscribed
        || match crate::watches::matching(&app.db, tenant, e).await {
            Ok(w) => !w.is_empty(),
            Err(err) => {
                tracing::warn!("finding a webhook event's watches: {err}");
                true
            }
        }
}

/// Publish an event that isn't a run of a commit: to its subject's subscribers and to those of its pull request,
/// issue or commit (see [`also_subjects`]). A comment on a pull request reaches its branch's subscribers too, when the
/// branch is known from the pull request's own events; a pull request that closes ends the subscriptions to it.
async fn publish_other(app: &App, tenant: &str, mut event: Event, source: &str) {
    let repo = event.body.get("repository").and_then(Value::as_str).map(str::to_string);
    let number = event.body.get("number").and_then(Value::as_i64);
    let branch = event.body.get("branch").and_then(Value::as_str).map(str::to_string);
    if let (true, Some(repo), Some(n)) = (event.kind.starts_with("github.pull_request"), &repo, number)
        && let Some(b) = &branch
        && let Err(e) = db::record_pr_branch(&app.db, tenant, repo, n, b).await
    {
        tracing::warn!("recording {repo}#{n}'s branch: {e}");
    }
    if event.kind == "github.issue_comment"
        && event.body.get("pr").and_then(Value::as_bool) == Some(true)
        && let (Some(repo), Some(n)) = (&repo, number)
    {
        match db::pr_branch(&app.db, tenant, repo, n).await {
            Ok(Some(b)) => {
                let before = people_summary("issue_comment", &event.body, event.subject.as_deref());
                event.subject = Some(format!("{repo}@{b}"));
                if let Some(o) = event.body.as_object_mut() {
                    o.insert("branch".into(), json!(b));
                }
                // The summary names the branch too, unless the endpoint's template wrote its own.
                if before.as_deref() == Some(event.summary.as_str())
                    && let Some(now) = people_summary("issue_comment", &event.body, event.subject.as_deref())
                {
                    event.summary = now;
                }
            }
            Ok(None) => {}
            Err(e) => tracing::warn!("reading {repo}#{n}'s branch: {e}"),
        }
    }
    let closed =
        event.kind == "github.pull_request" && event.body.get("action").and_then(Value::as_str) == Some("closed");
    let channel = event.channel.clone();
    let also = also_subjects(&event);
    // With nobody subscribed or watching, an event the fallback doesn't take is stored and goes nowhere.
    if !fallback_takes(&event) && !heard(app, tenant, &event, &also).await {
        if let Err(e) = db::add_event(&app.db, tenant, &event, source).await {
            tracing::warn!("storing a webhook event: {e}");
        }
        return;
    }
    let published = if also.is_empty() {
        crate::route::publish(app, tenant, event, source).await.map(|_| ())
    } else {
        crate::route::publish_matching(app, tenant, event, source, &also).await.map(|_| ())
    };
    if let Err(e) = published {
        tracing::warn!("publishing a webhook event: {e}");
    }
    if closed && let (Some(repo), Some(n)) = (&repo, number) {
        let subject = format!("{repo}#{n}");
        match db::drop_subject(&app.db, tenant, &channel, &subject).await {
            Ok(t) if !t.is_empty() => tracing::info!(%subject, ?t, "the pull request closed; its subscriptions ended"),
            Ok(_) => {}
            Err(e) => tracing::warn!("ending the subscriptions to {subject}: {e}"),
        }
    }
}

/// A workflow run event's commit and run, from the event's body (see `workflow_run_body`), or a CircleCI workflow's
/// result (CircleCI sends only completions, so its workflows are never pending).
fn commit_run(e: &Event) -> Option<CommitRun> {
    let b = &e.body;
    let s = |k: &str| b.get(k).and_then(Value::as_str).map(str::to_string);
    if e.kind == "circleci.workflow-completed" {
        let sha = s("sha").filter(|h| commit_subject(&format!("x@{h}")).is_some())?;
        return Some(CommitRun {
            repo: s("project")?,
            sha,
            run_id: circleci_run_id(&s("workflowId")?)?,
            workflow: s("workflow").unwrap_or_else(|| "workflow".into()),
            attempt: 1,
            status: "completed".into(),
        });
    }
    if e.kind != "github.workflow_run" {
        return None;
    }
    Some(CommitRun {
        repo: s("repository")?,
        sha: s("sha")?,
        run_id: b.get("runId")?.as_i64()?,
        workflow: s("workflow").unwrap_or_else(|| "workflow".into()),
        attempt: b.get("attempt").and_then(Value::as_i64).unwrap_or(1),
        status: s("action")?,
    })
}

/// A CircleCI workflow's UUID as a run ID: its first 60 bits, negative so it never meets a GitHub run's ID.
pub(crate) fn circleci_run_id(uuid: &str) -> Option<i64> {
    let hex: String = uuid.chars().filter(char::is_ascii_hexdigit).take(15).collect();
    (hex.len() == 15).then(|| i64::from_str_radix(&hex, 16).ok().map(|n| -n - 1)).flatten()
}

/// How soon a commit subscription whose last result didn't reach its session tries that result again.
pub const COMMIT_RETRY_SECS: i64 = 60;

/// How long a commit's subscriptions still wait after a CircleCI workflow's result: the pipeline's other workflows
/// usually finish within it. CircleCI says nothing when a workflow starts, so nothing is known to be pending, except
/// the workflows a setup workflow continued into (see `hooks_circleci.rs`), which are waited for in full.
pub const CIRCLECI_SETTLE_SECS: i64 = 15 * 60;

/// A subject naming a commit by a short sha (`owner/repo@1a2b3c4`), which no event ever matches.
fn short_sha_subject(subject: &str) -> bool {
    subject.rsplit_once('@').is_some_and(|(repo, sha)| {
        !repo.is_empty() && (7..40).contains(&sha.len()) && sha.bytes().all(|b| b.is_ascii_hexdigit())
    })
}

/// The other subjects an event reaches besides its own: the whole repository's `<owner/repo>`, a pull request's,
/// issue's or discussion's `<owner/repo>#<number>`, and a
/// commit's `<owner/repo>@<sha>` for a check suite another app (CircleCI, Buildkite) reports, whose results a commit
/// subscription waits for too. GitHub Actions' own suites aren't: their workflow runs already are.
fn also_subjects(e: &Event) -> Vec<String> {
    let b = &e.body;
    let s = |k: &str| b.get(k).and_then(Value::as_str);
    let mut out = vec![];
    // A CircleCI job's result reaches its commit's subscriptions: a job that failed in a workflow still going (one
    // that then waits at an approval job never completes) is heard at once, not only from the workflow's result
    // (sc-12555). The reader passes on only failures unless the endpoint says otherwise, and a commit subscription
    // that gathers its results takes only failures anyway.
    if e.kind == "circleci.job-completed" {
        if let (Some(project), Some(sha)) = (s("project"), s("sha")) {
            let commit = format!("{project}@{sha}");
            if commit_subject(&commit).is_some() {
                out.push(commit);
            }
        }
        return out;
    }
    let Some(repo) = s("repository") else { return out };
    // A subscription to the whole repository (`--subject owner/repo`) hears every event of it
    if e.subject.as_deref() != Some(repo) {
        out.push(repo.to_string());
    }
    if let Some(n) = b.get("number").and_then(Value::as_i64) {
        out.push(format!("{repo}#{n}"));
    }
    if e.kind == "github.check_suite"
        && s("action") == Some("completed")
        && s("app").is_some_and(|a| a != "github-actions")
        && let Some(sha) = s("sha")
    {
        out.push(format!("{repo}@{sha}"));
    }
    out
}

/// `<owner/repo>@<sha>` when `subject` names a full commit (40 lowercase hex digits).
pub fn commit_subject(subject: &str) -> Option<(&str, &str)> {
    let (repo, sha) = subject.rsplit_once('@')?;
    let hex = sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    (!repo.is_empty() && hex).then_some((repo, sha))
}

/// How long a commit subscription waits for its results when it doesn't say (`--within`).
pub const COMMIT_WITHIN_SECS: u64 = 45 * 60;
/// The longest it may wait: runs are kept a day.
pub const COMMIT_WITHIN_MAX_SECS: u64 = 24 * 3600;
/// A subscription made after every run completed still hears a re-run that starts this soon after (`gh run rerun`
/// then subscribe: GitHub's event for the new attempt may come a moment after).
pub const RERUN_GRACE_SECS: u64 = 5 * 60;

/// [`subscribe_seeing`] with no runs read from GitHub: the tests' shorthand.
#[cfg(test)]
pub async fn subscribe(app: &App, tenant: &str, s: &Subscription, within: Option<u64>) -> Result<Value, RpcError> {
    subscribe_seeing(app, tenant, s, within, &[]).await
}

/// A run of the commit GitHub's own record has as not finished, which the subscribing node read there because nothing
/// was pending here (sc-11846: the run's start was a delivery that failed). `{runId, workflow, attempt, status}`.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Running {
    pub run_id: i64,
    pub workflow: String,
    #[serde(default = "first_attempt")]
    pub attempt: i64,
    pub status: String,
}

fn first_attempt() -> i64 {
    1
}

/// At most this many runs from one subscribe.
pub const RUNNING_MAX: usize = 50;

/// Subscribe. A subscription to a commit is sent the results its runs already have, and lasts `within` seconds
/// (default [`COMMIT_WITHIN_SECS`]) from the last time one of its runs started; when none is pending it still hears a
/// re-run for [`RERUN_GRACE_SECS`]. The answer says what it found: `{commit: {subject, pending: [workflow],
/// delivered: [{summary, ok}], ended: false, waitSecs, rerunGrace}}`.
///
/// `running` are the runs GitHub still has going for the commit ([`Running`]): each recorded as pending unless a webhook
/// already told of it, so the subscription waits for them. A node may name runs that aren't real; the most that does is
/// keep the commit's subscriptions waiting until their deadline, which then says no result came.
pub async fn subscribe_seeing(
    app: &App,
    tenant: &str,
    s: &Subscription,
    within: Option<u64>,
    running: &[Running],
) -> Result<Value, RpcError> {
    let kind_ok =
        |k: &str| !k.is_empty() && k.len() <= 100 && k.chars().all(|c| c.is_ascii_alphanumeric() || "-_.:".contains(c));
    if s.kinds.len() > db::SUBSCRIPTION_KINDS_MAX || s.kinds.iter().any(|k| !kind_ok(k)) {
        return Err(RpcError::invalid_params(format!(
            "kinds: at most {}, each 1 to 100 letters, digits and - _ . : (github.issues, github.workflow_run)",
            db::SUBSCRIPTION_KINDS_MAX
        )));
    }
    crate::event_kinds::check(&app.db, tenant, &s.channel, &s.kinds).await?;
    let action_ok = |a: &str| !a.is_empty() && a.len() <= 50 && a.chars().all(|c| c.is_ascii_lowercase() || c == '_');
    if s.actions.len() > db::SUBSCRIPTION_KINDS_MAX || s.actions.iter().any(|a| !action_ok(a)) {
        return Err(RpcError::invalid_params(format!(
            "actions: at most {}, each 1 to 50 lowercase letters and _ (opened, created, submitted)",
            db::SUBSCRIPTION_KINDS_MAX
        )));
    }
    let login_ok =
        |l: &str| !l.is_empty() && l.len() <= 100 && l.chars().all(|c| c.is_ascii_alphanumeric() || "-_[]".contains(c));
    if s.skip_authors.len() > db::SUBSCRIPTION_KINDS_MAX || s.skip_authors.iter().any(|l| !login_ok(l)) {
        return Err(RpcError::invalid_params(format!(
            "skip authors: at most {}, each a GitHub login (letters, digits, - and _, or a bot's name[bot])",
            db::SUBSCRIPTION_KINDS_MAX
        )));
    }
    if let Some(subject) = s.subject.as_deref().filter(|x| x.contains('*') && db::subject_prefix(x).is_none()) {
        return Err(RpcError::invalid_params(format!(
            "{subject}: a subject takes `*` only as its end, after a `/` (visualci/*: every subject that starts with \
             visualci/)"
        )));
    }
    if let Some(subject) = s.subject.as_deref().filter(|x| short_sha_subject(x)) {
        return Err(RpcError::invalid_params(format!(
            "{subject} names a commit by a short sha, which no event matches: subscribe with the full sha \
             (fleetlayer subscribe {} --commit <rev>, in the repository's checkout)",
            s.channel
        )));
    }
    let Some((repo, sha)) = s.subject.as_deref().and_then(commit_subject) else {
        db::subscribe(&app.db, tenant, s).await.map_err(RpcError::internal)?;
        return Ok(json!({}));
    };
    let ok = |r: &Running| {
        r.run_id > 0
            && (1..=100).contains(&r.attempt)
            && !r.workflow.is_empty()
            && r.workflow.chars().count() <= 100
            && !r.workflow.chars().any(char::is_control)
            && ["requested", "queued", "pending", "waiting", "in_progress"].contains(&r.status.as_str())
    };
    if running.len() > RUNNING_MAX || !running.iter().all(ok) {
        return Err(RpcError::invalid_params(format!(
            "running: at most {RUNNING_MAX} runs, each {{runId, workflow (1 to 100 characters), attempt, status: \
             requested, queued, pending, waiting or in_progress}}"
        )));
    }
    let _one_at_a_time = app.hook_limits.commits.lock().await;
    db::subscribe(&app.db, tenant, s).await.map_err(RpcError::internal)?;
    for r in running {
        let run = db::CommitRun {
            repo: repo.to_string(),
            sha: sha.to_string(),
            run_id: r.run_id,
            workflow: r.workflow.clone(),
            attempt: r.attempt,
            status: r.status.clone(),
        };
        db::seed_run(&app.db, tenant, &s.channel, &run).await.map_err(RpcError::internal)?;
    }
    let (pending, done) = db::commit_state(&app.db, tenant, &s.channel, repo, sha).await.map_err(RpcError::internal)?;
    let mut delivered = vec![];
    // One that gathers its results isn't sent the ones it missed: its answer shows them (sc-10358).
    let gathered = s.gathers();
    for id in done.iter().copied().filter(|_| !gathered) {
        // Only the results its filters take (`--kind`, `--failures`).
        if let Some((e, source)) = db::event(&app.db, id).await.map_err(RpcError::internal)?.filter(|(e, _)| s.wants(e))
        {
            let r = crate::route::deliver_event(app, tenant, id, &e, &source, s.target.clone()).await;
            delivered.push(json!({"summary": e.summary, "ok": r.ok, "error": r.error}));
        }
    }
    let within = within.unwrap_or(COMMIT_WITHIN_SECS).clamp(60, COMMIT_WITHIN_MAX_SECS);
    // Every run had completed: it ends quietly after the grace, unless a re-run starts.
    let rerun_grace = pending.is_empty() && !done.is_empty();
    let wait = if rerun_grace { RERUN_GRACE_SECS.min(within) } else { within };
    db::set_commit_deadline(&app.db, tenant, s, db::now_ms() + wait as i64 * 1000, within)
        .await
        .map_err(RpcError::internal)?;
    let subject = format!("{repo}@{sha}");
    // Every run had completed and its answer shows them all: no summary is owed, unless a re-run comes.
    if gathered && rerun_grace {
        db::set_summarized(&app.db, tenant, &s.channel, &subject, &s.target, true).await.map_err(RpcError::internal)?;
    }
    let (list, _) =
        crate::commit_summary::summary(app, tenant, &s.channel, repo, sha, &done).await.map_err(RpcError::internal)?;
    Ok(json!({"commit": {"subject": subject, "pending": pending, "delivered": delivered,
        "results": crate::commit_summary::shown(&list), "gathered": gathered, "ended": false, "waitSecs": wait,
        "rerunGrace": rerun_grace}}))
}

/// Every 30 seconds, end the commit subscriptions past their deadline (see [`expire_commit_subscriptions`]).
pub async fn run_deadlines(app: Arc<App>) {
    loop {
        if let Err(e) = expire_commit_subscriptions(&app, db::now_ms()).await {
            tracing::warn!("ending commit subscriptions past their deadline: {e}");
        }
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
    }
}

/// Deliver again to `target` the results in `done` (event IDs) whose delivery to it failed, marking each that gets
/// through. While one still fails and the oldest is younger than the subscription's wait (`within`, seconds), the
/// subscription comes back with a deadline [`COMMIT_RETRY_SECS`] away, to try again.
async fn retry_results(
    app: &App,
    tenant: &str,
    channel: &str,
    subject: &str,
    target: &str,
    done: &[i64],
    within: i64,
    now: i64,
) -> anyhow::Result<()> {
    // Made under the target's own grant: when that's gone, nothing more is delivered and it isn't renewed (sc-9905).
    if !crate::route::grant_holds(app, tenant, target, channel).await {
        return Ok(());
    }
    let mut oldest_failing: Option<i64> = None;
    for (id, at) in db::undelivered(&app.db, tenant, target, done).await? {
        let Some((e, source)) = db::event(&app.db, id).await? else { continue };
        let r = crate::route::deliver_event(app, tenant, id, &e, &source, target.to_string()).await;
        if r.ok {
            db::mark_delivered(&app.db, id, target).await?;
            tracing::info!(%subject, %target, "a commit's result reached its session on a later try");
        } else {
            oldest_failing = Some(oldest_failing.map_or(at, |o: i64| o.min(at)));
        }
    }
    let within_ms = within.max(COMMIT_RETRY_SECS) * 1000;
    if let Some(at) = oldest_failing
        && now - at < within_ms
    {
        let s = Subscription {
            channel: channel.into(),
            subject: Some(subject.into()),
            target: target.into(),
            each: true,
            ..Default::default()
        };
        db::subscribe(&app.db, tenant, &s).await?;
        db::set_commit_deadline(&app.db, tenant, &s, now + COMMIT_RETRY_SECS * 1000, within as u64).await?;
    }
    Ok(())
}

/// Tell `target` the summary of a commit whose runs all completed; while it can't be told and the last result is
/// younger than the subscription's wait (`within`, seconds), it comes back [`COMMIT_RETRY_SECS`] away to try again.
async fn retry_summary(
    app: &App,
    tenant: &str,
    channel: &str,
    subject: &str,
    target: &str,
    done: &[i64],
    within: i64,
    now: i64,
) -> anyhow::Result<()> {
    let Some((repo, sha)) = commit_subject(subject) else { return Ok(()) };
    let (list, words) = crate::commit_summary::summary(app, tenant, channel, repo, sha, done).await?;
    if crate::commit_summary::tell(app, tenant, channel, subject, target, &words).await {
        return Ok(());
    }
    let last = list.iter().map(|o| o.at).max().unwrap_or(now);
    if now - last < within.max(COMMIT_RETRY_SECS) * 1000 {
        let s = Subscription {
            channel: channel.into(),
            subject: Some(subject.into()),
            target: target.into(),
            ..Default::default()
        };
        db::subscribe(&app.db, tenant, &s).await?;
        db::set_commit_deadline(&app.db, tenant, &s, now + COMMIT_RETRY_SECS * 1000, within as u64).await?;
    }
    Ok(())
}

/// End the commit subscriptions past their deadline at `now` (ms). One whose runs had all completed (it waited only
/// for a re-run) ends quietly; any other tells its session that no result came, so it checks for itself instead of
/// waiting on a result that was lost (GitHub doesn't retry a delivery that failed, as during a control-plane
/// restart). Answers how many were told.
pub async fn expire_commit_subscriptions(app: &App, now: i64) -> anyhow::Result<usize> {
    // Not in the same moment as a result for the same commit: never both the result and "no result".
    let _one_at_a_time = app.hook_limits.commits.lock().await;
    let mut told = 0;
    for x in db::take_expired_subscriptions(&app.db, now).await? {
        let db::Expired { tenant, channel, subject, target, within, gathers, summarized } = x;
        let Some((repo, sha)) = commit_subject(&subject) else { continue };
        let (pending, done) = db::commit_state(&app.db, &tenant, &channel, repo, sha).await?;
        // Not one run of the commit was heard while a session waited for it: a miss, for a repository whose CI
        // results do come here (one in the last week). A repository whose CI reports elsewhere (CircleCI without its
        // own webhook) never sends a run, and that's no sign its webhook is down.
        if pending.is_empty()
            && done.is_empty()
            && db::had_ci_result(&app.db, &tenant, &channel, repo, now - CI_RESULTS_SEEN_MS).await?
        {
            db::note_delivery_miss(&app.db, &tenant, &channel, repo, sha).await?;
        }
        if pending.is_empty() && !done.is_empty() {
            // Every run completed: what it waited for is the results, so any that didn't reach the session go again
            // now, and keep going while it's within its wait; then it ends quietly. One that gathers them is owed
            // only its summary (CircleCI's, after the pipeline settled; or one that couldn't be told before).
            if gathers {
                if !summarized {
                    retry_summary(app, &tenant, &channel, &subject, &target, &done, within, now).await?;
                }
            } else if !target.starts_with("plugin:") {
                retry_results(app, &tenant, &channel, &subject, &target, &done, within, now).await?;
            }
            continue;
        }
        if target.starts_with("plugin:") {
            continue;
        }
        // A CircleCI workflow whose jobs failed can still wait at an approval job, and then never reports (sc-12555):
        // its failed jobs are named, and it's never "nothing failed".
        let failed = db::failed_jobs_of_pending(&app.db, &tenant, &channel, repo, sha).await?;
        // CircleCI sends nothing while a workflow waits on an approval job (sc-11901): only CircleCI's workflows left,
        // and nothing failed, most likely means a hold, said as such.
        let held = if !failed.is_empty() {
            Some(failing_text(&channel, repo, sha, &failed, within))
        } else if db::pending_only_circleci(&app.db, &tenant, &channel, repo, sha).await? {
            let (list, _) = crate::commit_summary::summary(app, &tenant, &channel, repo, sha, &done).await?;
            // At least one result heard: with none, a webhook that's down looks the same, and isn't "nothing failed".
            (!list.is_empty() && list.iter().all(|o| o.conclusion == "success"))
                .then(|| held_text(&channel, repo, sha, &pending, &list, within))
        } else {
            None
        };
        let text = held.unwrap_or_else(|| deadline_text(&channel, repo, sha, &pending, within));
        let d = fleetlayer_protocol::link::DeliverRequest {
            name: String::new(),
            delivery_id: format!("commit-deadline-{channel}-{subject}-{target}-{now}"),
            deadline_ms: None,
            kind: fleetlayer_protocol::ext::DeliveryKind::Message,
            subkind: Some("subscription.expired".into()),
            untrusted: false,
            from: fleetlayer_protocol::ext::From { label: "subscriptions".into(), ..Default::default() },
            text,
            outside_data: false,
            untrusted_sender: false,
            queue: true,
            repeat_key: Some(format!("subscription:{channel}:{subject}")),
            outside_token: None,
            address: None,
            usage_notice: false,
            child_last: None,
            session_rules: None,
        };
        match crate::route::deliver(app, &tenant, &target, d).await {
            Ok(_) => told += 1,
            Err(e) => tracing::info!(%target, %subject, "a commit subscription's end couldn't be told: {}", e.message),
        }
    }
    Ok(told)
}

/// What a session hears when only CircleCI workflows are left and nothing reported failed: CircleCI sends no event
/// while a workflow waits on an approval job, nor for one on hold, so that's what it most likely is (sc-11901).
fn held_text(
    channel: &str,
    repo: &str,
    sha: &str,
    pending: &[String],
    passed: &[crate::commit_summary::Outcome],
    within: i64,
) -> String {
    let short = &sha[..7];
    let mins = (within / 60).max(1);
    let passed = if passed.is_empty() {
        String::new()
    } else {
        let names: Vec<&str> = passed.iter().map(|o| o.workflow.as_str()).collect();
        format!(" ({} passed)", names.join(", "))
    };
    format!(
        "{channel} for {repo}@{short}: nothing failed{passed}, and {} hadn't finished within {mins} minutes. \
         CircleCI sends nothing while a workflow waits for an approval job, so it's most likely on hold for an approval \
         (or a job is still running): check it once on CircleCI's page. This subscription has ended; subscribe again \
         (fleetlayer subscribe {channel} --commit {short}) to keep waiting.",
        pending.join(", ")
    )
}

/// What a session hears when its commit's subscription ends while CircleCI jobs of a workflow that hasn't reported
/// have failed (sc-12555): the commit is red, whatever the workflow still waits for.
fn failing_text(channel: &str, repo: &str, sha: &str, failed: &[String], within: i64) -> String {
    const NAMED: usize = 10;
    let short = &sha[..7];
    let mins = (within / 60).max(1);
    let mut jobs = failed.iter().take(NAMED).cloned().collect::<Vec<_>>().join(", ");
    if failed.len() > NAMED {
        jobs.push_str(&format!(" and {} more", failed.len() - NAMED));
    }
    let (n, them) = if failed.len() == 1 { ("A job", "it") } else { ("Jobs", "them") };
    format!(
        "{channel} for {repo}@{short} is failing: {n} failed ({jobs}) in a workflow that hadn't finished within {mins} \
         minutes. A CircleCI workflow can wait at an approval job after a job failed, so don't take the wait for a \
         pass: fix {them} or rerun {them}. This subscription has ended; subscribe again \
         (fleetlayer subscribe {channel} --commit {short}) to hear the next result."
    )
}

/// What a session hears when its commit subscription ends with results missing.
fn deadline_text(channel: &str, repo: &str, sha: &str, pending: &[String], within: i64) -> String {
    let short = &sha[..7];
    let mins = (within / 60).max(1);
    let what = if pending.is_empty() {
        "no runs seen for it at all".to_string()
    } else {
        format!("{} still pending as far as Fleetlayer heard", pending.join(", "))
    };
    format!(
        "No {channel} result for {repo}@{short} within {mins} minutes ({what}). A result can be lost (GitHub doesn't \
         retry a delivery that failed), so check it yourself, once: gh api \"repos/{repo}/actions/runs?head_sha={sha}\" \
         (or the CI service's own page). This subscription has ended; subscribe again (fleetlayer subscribe {channel} \
         --commit {short}) to keep waiting."
    )
}

/// Read a webhook as an event: GitHub's by its headers, anything else generically.
pub fn to_event(channel: &str, headers: &HeaderMap, query: &HashMap<String, String>, body: &[u8]) -> Event {
    let json: Option<Value> = serde_json::from_slice(body).ok();
    if let (Some(kind), Some(j)) = (header(headers, "x-github-event"), json.as_ref()) {
        let (subject, summary) = github(kind, j);
        // Only what a session needs, never GitHub's raw payload: it's long, and full of URLs (a ping's includes the
        // endpoint's own).
        let body_value = match kind {
            "workflow_run" => workflow_run_body(j).unwrap_or_else(|| github_body(kind, j)),
            "ping" => Value::Null,
            _ => github_body(kind, j),
        };
        let summary = people_summary(kind, &body_value, subject.as_deref()).unwrap_or(summary);
        let mut event = Event {
            channel: channel.into(),
            kind: format!("github.{kind}"),
            subject: query.get("subject").cloned().or(subject),
            at: jiff::Timestamp::now(),
            dedupe_key: header(headers, "x-github-delivery").map(|d| format!("github:{d}")),
            summary,
            body: body_value,
        };
        crate::hooks_blocked::mark(&mut event, j);
        return event;
    }
    generic_event(channel, headers, query, body)
}

/// Any webhook, generically: its `summary`, `text`, `message` or `title` field, else its text; the kind, subject and
/// repeat key from the query, headers or fields.
pub fn generic_event(channel: &str, headers: &HeaderMap, query: &HashMap<String, String>, body: &[u8]) -> Event {
    let json: Option<Value> = serde_json::from_slice(body).ok();
    let body_value = json.clone().unwrap_or_else(|| Value::String(String::from_utf8_lossy(body).into_owned()));
    let field = |k: &str| json.as_ref().and_then(|j| j.get(k)).and_then(Value::as_str).map(str::to_string);
    let summary = field("summary")
        .or_else(|| field("text"))
        .or_else(|| field("message"))
        .or_else(|| field("title"))
        .unwrap_or_else(|| {
            let s = String::from_utf8_lossy(body);
            s.chars().take(200).collect::<String>().trim().to_string()
        });
    Event {
        channel: channel.into(),
        kind: query.get("kind").cloned().or_else(|| field("kind")).unwrap_or_else(|| "webhook".into()),
        subject: query
            .get("subject")
            .cloned()
            .or_else(|| header(headers, "x-fleetlayer-subject").map(str::to_string))
            .or_else(|| field("subject")),
        at: jiff::Timestamp::now(),
        dedupe_key: header(headers, "x-fleetlayer-dedupe").map(str::to_string).or_else(|| field("dedupe_key")),
        summary: if summary.is_empty() { "(empty)".into() } else { summary },
        body: body_value,
    }
}

/// Alertmanager's webhook, known by `?kind=alertmanager` or by its body (`version`, `alerts[]` and `groupKey`): one event
/// per alert, `[FIRING] HighMemory (warning, talira): Memory above 90%`. The subject is `?subject=` when given, else
/// the label `?subject_label=` names (default `alertname`), so an owner subscribes to the alerts it owns. Several
/// labels, comma-separated, are joined with `/` (`namespace,alertname`: `talira/HighMemory`, which a subscription to
/// `talira/*` hears); a label the alert lacks is left out. The dedupe
/// key is the alert's fingerprint, status and start, so Alertmanager repeating a firing alert reaches nobody twice,
/// while its resolution, or the same alert firing again later, does. None for anything else, unless `pinned` (the
/// endpoint's reader is Alertmanager's), when any body with `alerts[]` is read as alerts.
pub fn alertmanager_events(
    channel: &str,
    query: &HashMap<String, String>,
    body: &[u8],
    pinned: bool,
) -> Option<Vec<Event>> {
    let j: Value = serde_json::from_slice(body).ok()?;
    let alerts = j.get("alerts")?.as_array()?;
    let by_body = j.get("version").is_some() && j.get("groupKey").is_some();
    if !by_body && !pinned && query.get("kind").map(String::as_str) != Some("alertmanager") {
        return None;
    }
    let text = |v: &Value, path: &[&str]| -> Option<String> {
        let mut cur = v;
        for p in path {
            cur = cur.get(p)?;
        }
        match cur {
            Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        }
    };
    let one_line = |s: &str, max: usize| {
        let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
        if one.chars().count() <= max { one } else { format!("{}…", one.chars().take(max).collect::<String>()) }
    };
    let subject_labels: Vec<&str> = query
        .get("subject_label")
        .map_or("alertname", String::as_str)
        .split(',')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(5)
        .collect();
    let receiver = j.get("receiver").cloned().unwrap_or(Value::Null);
    let events = alerts
        .iter()
        .map(|a| {
            let status = text(a, &["status"]).unwrap_or_else(|| "firing".into());
            let name = text(a, &["labels", "alertname"]).unwrap_or_else(|| "alert".into());
            let tags: Vec<String> = ["severity", "namespace", "instance", "node", "pod"]
                .iter()
                .filter_map(|l| text(a, &["labels", l]))
                .collect();
            let what = text(a, &["annotations", "summary"])
                .or_else(|| text(a, &["annotations", "description"]))
                .unwrap_or_default();
            let tags = if tags.is_empty() { String::new() } else { format!(" ({})", tags.join(", ")) };
            let summary = one_line(&format!("[{}] {name}{tags}: {what}", status.to_uppercase()), 300);
            let id = text(a, &["fingerprint"]).unwrap_or_else(|| {
                let mut labels = a.get("labels").cloned().unwrap_or(Value::Null).to_string();
                labels.truncate(200);
                labels
            });
            let starts = text(a, &["startsAt"]).unwrap_or_default();
            let mut body = a.clone();
            if let Some(o) = body.as_object_mut() {
                o.insert("receiver".into(), receiver.clone());
            }
            Event {
                channel: channel.into(),
                kind: "alertmanager.alert".into(),
                subject: query.get("subject").cloned().or_else(|| {
                    let parts: Vec<String> = subject_labels.iter().filter_map(|l| text(a, &["labels", l])).collect();
                    (!parts.is_empty()).then(|| parts.join("/"))
                }),
                at: jiff::Timestamp::now(),
                dedupe_key: Some(format!("alertmanager:{id}:{status}:{starts}")),
                summary,
                body,
            }
        })
        .collect();
    Some(events)
}

/// The fields of any other GitHub event a session can use: the event, action, repository, branch, commit,
/// conclusion and the one page about it.
fn github_body(kind: &str, j: &Value) -> Value {
    let s = |p: &str| j.pointer(p).and_then(Value::as_str);
    let first = |ps: &[&str]| ps.iter().find_map(|p| s(p));
    let mut out = serde_json::Map::new();
    out.insert("event".into(), json!(kind));
    let fields = [
        ("action", first(&["/action"])),
        ("repository", first(&["/repository/full_name"])),
        (
            "branch",
            first(&[
                "/check_suite/head_branch",
                "/check_run/check_suite/head_branch",
                "/pull_request/head/ref",
                "/ref",
            ])
            .map(|r| r.strip_prefix("refs/heads/").unwrap_or(r)),
        ),
        (
            "sha",
            first(&["/check_suite/head_sha", "/check_run/head_sha", "/pull_request/head/sha", "/after"])
                .or_else(|| first(&["/sha"]).filter(|_| kind == "status")),
        ),
        ("conclusion", first(&["/check_suite/conclusion", "/check_run/conclusion"])),
        // The app that reports a check (circleci-checks, github-actions)
        ("app", first(&["/check_suite/app/slug", "/check_run/app/slug"])),
        // Who did it: the reviewer, the commenter, else whoever acted
        ("author", first(&["/review/user/login", "/comment/user/login", "/sender/login"])),
        ("review", first(&["/review/state"]).filter(|_| kind == "pull_request_review")),
        ("path", first(&["/comment/path"]).filter(|_| kind == "pull_request_review_comment")),
        ("tag", first(&["/release/tag_name"])),
        // Why the merge queue dropped a pull request, or its auto-merge was switched off
        ("reason", first(&["/reason"]).filter(|_| kind == "pull_request")),
        // A commit status (CircleCI and others report each job as one): its job and state
        ("context", first(&["/context"]).filter(|_| kind == "status")),
        ("state", first(&["/state"]).filter(|_| kind == "status")),
        // CircleCI's says an approval job is on hold (sc-12570)
        ("description", first(&["/description"]).filter(|_| kind == "status")),
        (
            "url",
            first(&[
                "/review/html_url",
                "/comment/html_url",
                "/release/html_url",
                "/discussion/html_url",
                "/check_run/html_url",
                "/pull_request/html_url",
                "/issue/html_url",
                "/compare",
            ])
            .or_else(|| first(&["/target_url"]).filter(|_| kind == "status"))
            .filter(|u| u.starts_with("https://") || u.starts_with("http://")),
        ),
    ];
    for (k, v) in fields {
        if let Some(v) = v {
            out.insert(k.into(), json!(v));
        }
    }
    // A pull request's number and whether it merged, so a subscriber knows which PR changed and how it ended
    if let Some(n) = j
        .pointer("/pull_request/number")
        .or_else(|| j.pointer("/issue/number"))
        .or_else(|| j.pointer("/discussion/number"))
        .and_then(Value::as_i64)
    {
        out.insert("number".into(), json!(n));
        // Whether it's a pull request (an issue comment can be on either)
        let pr = j.get("pull_request").is_some() || j.pointer("/issue/pull_request").is_some();
        out.insert("pr".into(), json!(pr));
    }
    if let Some(t) = first(&["/pull_request/title", "/issue/title", "/discussion/title", "/release/name"]) {
        out.insert("title".into(), json!(first_line(t)));
    }
    if let Some(l) =
        j.pointer("/comment/line").and_then(Value::as_i64).filter(|_| kind == "pull_request_review_comment")
    {
        out.insert("line".into(), json!(l));
    }
    // What a reviewer or commenter wrote, the start of it: outside data, as the whole event is
    let opened = matches!(s("/action"), Some("opened" | "created")) && matches!(kind, "issues" | "discussion");
    let own_text = if opened { first(&["/issue/body", "/discussion/body"]) } else { None };
    if let Some(t) = first(&["/review/body", "/comment/body"]).or(own_text).map(str::trim).filter(|t| !t.is_empty()) {
        let short: String = t.chars().take(500).collect();
        out.insert("text".into(), json!(if short.len() < t.len() { format!("{short}…") } else { short }));
    }
    if let Some(m) = j.pointer("/pull_request/merged").and_then(Value::as_bool) {
        out.insert("merged".into(), json!(m));
    }
    // Whoever acted, when it isn't the author (someone editing another's comment), and whether either is a bot, for
    // `fleetlayer subscribe --skip-author` and `--skip-bots`
    let author =
        ["/review/user", "/comment/user", "/sender"].iter().find_map(|p| j.pointer(p).filter(|u| u.is_object()));
    let sender = j.pointer("/sender").filter(|u| u.is_object());
    let login = |u: &Value| u.get("login").and_then(Value::as_str).map(str::to_string);
    if let Some(who) = sender.and_then(login).filter(|w| author.and_then(login).as_ref() != Some(w)) {
        out.insert("sender".into(), json!(who));
    }
    let bot = |u: &Value| {
        u.get("type").and_then(Value::as_str) == Some("Bot") || login(u).is_some_and(|l| l.ends_with("[bot]"))
    };
    if author.into_iter().chain(sender).any(bot) {
        out.insert("bot".into(), json!(true));
    }
    // A bot editing a comment (its own build status, kept current): subscribers hear it only with --bot-edits.
    if j.pointer("/action").and_then(Value::as_str) == Some("edited")
        && j.pointer("/comment").is_some()
        && sender.is_some_and(bot)
    {
        out.insert("botEdit".into(), json!(true));
    }
    Value::Object(out)
}

/// Whether `e` is a bot editing a comment (on an issue, a pull request, a commit or a discussion: every event with a
/// `comment` that sets `botEdit`, sc-11698), which a subscription hears only with `--bot-edits`. A bot's new comment,
/// and a person's edit of a bot's comment, aren't.
pub fn bot_edit(e: &fleetlayer_protocol::ext::Event) -> bool {
    e.kind.starts_with("github.") && e.body.get("botEdit").and_then(Value::as_bool) == Some(true)
}

/// Replace the endpoint's secret wherever it appears in what's delivered: the summary, subject and every string in
/// the body.
fn redact_event(e: &mut Event, secret: &str) {
    if secret.is_empty() {
        return;
    }
    redact_value(&mut e.body, secret);
    e.summary = e.summary.replace(secret, MARK);
    if let Some(s) = &mut e.subject {
        *s = s.replace(secret, MARK);
    }
}

const MARK: &str = "[redacted]";

/// Replace `secret` in every string in `v`.
fn redact_value(v: &mut Value, secret: &str) {
    if secret.is_empty() {
        return;
    }
    match v {
        Value::String(s) if s.contains(secret) => *s = s.replace(secret, MARK),
        Value::Array(a) => a.iter_mut().for_each(|v| redact_value(v, secret)),
        Value::Object(o) => o.values_mut().for_each(|v| redact_value(v, secret)),
        _ => {}
    }
}

/// What a session needs from a workflow run, in place of GitHub's whole payload (tens of kilobytes).
fn workflow_run_body(j: &Value) -> Option<Value> {
    let s = |p: &str| j.pointer(p).and_then(Value::as_str);
    let w = |k: &str| j.pointer(&format!("/workflow_run/{k}")).cloned().unwrap_or(Value::Null);
    Some(json!({
        "repository": s("/repository/full_name")?,
        "branch": w("head_branch"),
        "sha": s("/workflow_run/head_sha")?,
        "commit": s("/workflow_run/head_commit/message").map(first_line),
        "workflow": w("name"),
        "action": s("/action")?,
        "conclusion": w("conclusion"),
        "url": w("html_url"),
        "runId": j.pointer("/workflow_run/id")?.as_i64()?,
        "attempt": w("run_attempt"),
        "event": w("event"),
        "defaultBranch": s("/repository/default_branch"),
    }))
}

/// `link/endpoints`: the endpoints `caller` may `read` (`endpoint:<label>`), without their secrets, and the subjects
/// nobody heard in the last day on the channels it may subscribe to (`unheard.rs`).
pub async fn endpoints_for(app: &App, tenant: &str, caller: &str) -> Result<Value, RpcError> {
    let mut out = vec![];
    for e in db::endpoints(&app.db, tenant).await.map_err(RpcError::internal)? {
        if crate::authz::may_read(app, tenant, caller, &format!("endpoint:{}", e.label)).await {
            out.push(e);
        }
    }
    let unheard = crate::unheard::listed_for(app, tenant, caller).await.map_err(RpcError::internal)?;
    Ok(json!({"endpoints": out, "unheard": unheard}))
}

/// The endpoints of `all` that `who` (`person:<handle>`) may see in the dashboard: every one for an admin, otherwise
/// those they may `read`, their own machines' (sc-10308).
pub async fn endpoints_a_person_reads(app: &App, tenant: &str, who: &str, all: Vec<db::Endpoint>) -> Vec<db::Endpoint> {
    let admin = app.authz.fleet(&app.db).await.ok().is_some_and(|f| {
        let handle = who.strip_prefix("person:").unwrap_or_default();
        f.tenant(tenant).and_then(|t| t.people.get(handle)).is_some_and(|p| p.role == "admin")
    });
    if admin {
        return all;
    }
    let mut mine = vec![];
    for e in all {
        let target = format!("endpoint:{}", e.label);
        if matches!(crate::authz::dry(app, tenant, who, "read", &target).await, crate::authz::Dry::Allowed { .. }) {
            mine.push(e);
        }
    }
    mine
}

/// `link/endpoint_config`: show an endpoint's settings (`read` on `endpoint:<label>`), or change them. A change needs
/// the endpoint to be owned by the asking node and `write` on `endpoint:<label>`: a parser sees raw payloads and can drop
/// them, so only the endpoint's own role may point it anywhere. A parser can only be attached on the asking node.
pub async fn endpoint_config(
    app: &App,
    tenant: &str,
    node: &str,
    r: &fleetlayer_protocol::link::EndpointConfigRequest,
) -> Result<Value, RpcError> {
    let e =
        db::find_endpoint(&app.db, tenant, &r.endpoint).await.map_err(|e| RpcError::invalid_params(e.to_string()))?;
    let target = format!("endpoint:{}", e.label);
    let Some(change) = &r.change else {
        crate::authz::check(app, tenant, &r.caller, "read", &target).await?;
        return Ok(json!({"endpoint": e}));
    };
    if e.owner.as_deref() != Some(node) {
        return Err(RpcError::refused(match &e.owner {
            Some(o) => format!(
                "endpoint {} belongs to node {o}: only its agents change its settings (the person moves it with \
                 fleetlayer admin endpoint owner)",
                e.label
            ),
            None => format!(
                "endpoint {} has no owner, so only the person changes its settings (fleetlayer admin endpoint owner \
                 {} <node> gives it to a node's agents)",
                e.label, e.label
            ),
        }));
    }
    crate::authz::check(app, tenant, &r.caller, "write", &target).await?;
    let change: crate::endpoint_config::ConfigChange =
        serde_json::from_value(change.clone()).map_err(RpcError::invalid_params)?;
    if let Some(p) = change.parser.as_deref().filter(|p| !p.is_empty())
        && p != node
    {
        return Err(RpcError::refused(format!("a parser runs on the node that attaches it ({node}), not {p}")));
    }
    let config = change.apply_to_endpoint(&e.config, e.signed).map_err(|e| RpcError::invalid_params(e.to_string()))?;
    db::set_endpoint_config(&app.db, tenant, &e.id, &config).await.map_err(RpcError::internal)?;
    tracing::info!(endpoint = %e.label, caller = %r.caller, settings = ?config.describe(), "endpoint settings changed");
    let e = db::find_endpoint(&app.db, tenant, &e.id).await.map_err(RpcError::internal)?;
    Ok(json!({"endpoint": e}))
}

/// How far back a repository's CI results must have come for a commit with no run to count as a missed delivery.
pub const CI_RESULTS_SEEN_MS: i64 = 7 * 24 * 3600 * 1000;

/// How many different commits in a row, with no delivery from their repository in between, make a problem.
pub const DELIVERY_MISSES_PROBLEM: i64 = 2;

/// Repositories whose pushes went unheard: at least [`DELIVERY_MISSES_PROBLEM`] commit subscriptions in a row, to
/// different commits, ended with not one run of their commit delivered, the last within three days. Its webhook is
/// likely missing, switched off or failing, and agents wait on results that never come.
pub async fn delivery_problems(db: &crate::db::Db) -> Vec<String> {
    let since = db::now_ms() - 3 * 24 * 3600 * 1000;
    let Ok(gaps) = db::delivery_gaps(db, since).await else { return vec![] };
    let mut starved = vec![];
    for g in gaps.into_iter().filter(|g| g.2 >= DELIVERY_MISSES_PROBLEM) {
        // Only a repository whose CI results come here can be starved of them: one recorded before that rule (a
        // CircleCI repository) stops counting at once, without waiting for its next delivery.
        let tenants = db::delivery_gap_tenants(db, &g.0, &g.1).await.unwrap_or_default();
        let mut seen = false;
        for t in &tenants {
            seen |= db::had_ci_result(db, t, &g.0, &g.1, db::now_ms() - CI_RESULTS_SEEN_MS).await.unwrap_or(true);
        }
        if seen {
            starved.push(g);
        }
    }
    starved
        .into_iter()
        .map(|(channel, repo, misses, sha, at)| {
            let ago = ((db::now_ms() - at) / 60_000).max(0);
            format!(
                "{channel}: nothing delivered for {repo} while agents waited on {misses} commits in a row (the last \
                 {repo}@{}, {ago} minutes ago): its webhook may be missing, switched off or failing (GitHub's Recent \
                 Deliveries for the hook says which). Clears with its next delivery",
                &sha[..sha.len().min(7)]
            )
        })
        .collect()
}

/// Endpoints whose parser needs looking at, for `/healthz`: one that failed within the last hour (the generic reader
/// stood in), and one that got deliveries all day and dropped every one (a parser that prints nothing silences its
/// alerts).
pub async fn parser_problems(db: &crate::db::Db) -> Vec<String> {
    const HOUR: i64 = 3600 * 1000;
    let now = db::now_ms();
    let Ok(all) = db::parser_endpoints(db).await else { return vec![] };
    let mut out = vec![];
    for (_, e) in all {
        let (Some(p), Some(st)) = (&e.config.parser, &e.parser_stats) else { continue };
        if let (Some(at), Some(err)) = (st.last_error_at, &st.last_error)
            && now - at < HOUR
        {
            out.push(format!(
                "endpoint {}: its parser on {} failed within the last hour ({} of {} deliveries since it was \
                 attached; last: {err})",
                e.label, p.node, st.errors, st.runs
            ));
        }
        let day_ago = now - 24 * HOUR;
        let busy = e.last_event_at.is_some_and(|t| t >= day_ago);
        if st.since.is_some_and(|s| s <= day_ago) && busy && st.last_kept_at.is_none_or(|k| k < day_ago) {
            out.push(format!(
                "endpoint {}: its parser on {} has dropped every delivery for a day ({} dropped in all)",
                e.label, p.node, st.drops
            ));
        }
    }
    out
}

/// A commit message's title, at most 100 characters.
fn first_line(m: &str) -> String {
    let line = m.lines().next().unwrap_or_default().trim();
    if line.chars().count() > 100 { format!("{}…", line.chars().take(99).collect::<String>()) } else { line.into() }
}

/// A one-line summary of what people did on GitHub (a pull request opened, merged or closed, a review, a comment, a
/// release), from the event's body (see [`github_body`]): `Review changes_requested by alice on o/r#12 (fix-login)
/// "Fix the login form" <url>`. None for other events.
fn people_summary(kind: &str, b: &Value, subject: Option<&str>) -> Option<String> {
    let s = |k: &str| b.get(k).and_then(Value::as_str);
    let repo = s("repository")?;
    let action = s("action").unwrap_or("updated");
    let by = s("author").map(|a| format!(" by {a}")).unwrap_or_default();
    let item = match b.get("number").and_then(Value::as_i64) {
        Some(n) => format!("{repo}#{n}"),
        None => repo.to_string(),
    };
    let branch = s("branch").map(|br| format!(" ({br})")).unwrap_or_default();
    let title = s("title").map(|t| format!(" \"{t}\"")).unwrap_or_default();
    let url = s("url").map(|u| format!(" {u}")).unwrap_or_default();
    let line = match kind {
        "pull_request" => {
            // A drop is `github.pull_request.blocked` (hooks_blocked.rs); a merge may say so by its reason alone
            let merged = b.get("merged").and_then(Value::as_bool) == Some(true)
                || s("reason").is_some_and(crate::hooks_blocked::merged_reason);
            let what = match (action, merged) {
                ("closed", true) => "merged",
                ("dequeued", true) => "left the merge queue, merged",
                ("dequeued", _) => "left the merge queue",
                (a, _) => a,
            };
            let number = b.get("number").and_then(Value::as_i64).map(|n| format!(" #{n}")).unwrap_or_default();
            let on = subject.unwrap_or(repo);
            format!("PR{number} {what} on {on}{title}{by}{url}")
        }
        "pull_request_review" => {
            let what = match action {
                "submitted" => s("review").unwrap_or("submitted").to_string(),
                a => a.to_string(),
            };
            format!("Review {what}{by} on {item}{branch}{title}{url}")
        }
        "pull_request_review_comment" => {
            let at = match (s("path"), b.get("line").and_then(Value::as_i64)) {
                (Some(p), Some(l)) => format!(" at {p}:{l}"),
                (Some(p), None) => format!(" at {p}"),
                _ => String::new(),
            };
            let what = if action == "created" { String::new() } else { format!(" {action}") };
            format!("Review comment{what}{by} on {item}{branch}{at}{url}")
        }
        "issue_comment" => {
            let what = if action == "created" { String::new() } else { format!(" {action}") };
            format!("Comment{what}{by} on {item}{branch}{title}{url}")
        }
        "issues" => format!("Issue {action}{by} on {item}{title}{url}"),
        "discussion" => format!("Discussion {action}{by} on {item}{title}{url}"),
        "discussion_comment" => {
            let what = if action == "created" { String::new() } else { format!(" {action}") };
            format!("Discussion comment{what}{by} on {item}{title}{url}")
        }
        "release" => {
            let tag = s("tag").map(|t| format!(" {t}")).unwrap_or_default();
            format!("Release{tag} {action} on {repo}{url}")
        }
        _ => return None,
    };
    Some(line)
}

/// GitHub: the subject is `<owner/repo>@<branch>` where the event has a branch, and a one-line summary.
fn github(kind: &str, j: &Value) -> (Option<String>, String) {
    let s = |p: &str| j.pointer(p).and_then(Value::as_str);
    let repo = s("/repository/full_name");
    let branch = s("/check_suite/head_branch")
        .or_else(|| s("/check_run/check_suite/head_branch"))
        .or_else(|| s("/workflow_run/head_branch"))
        .or_else(|| s("/pull_request/head/ref"))
        .or_else(|| s("/ref").map(|r| r.strip_prefix("refs/heads/").unwrap_or(r)));
    let subject = match (repo, branch) {
        (Some(r), Some(b)) => Some(format!("{r}@{b}")),
        (Some(r), None) => Some(r.to_string()),
        _ => None,
    };
    if kind == "ping" {
        let what = s("/hook/type").unwrap_or("hook");
        let summary = match &subject {
            Some(r) => format!("GitHub's webhook ping: the {what} hook for {r} reaches Fleetlayer"),
            None => format!("GitHub's webhook ping: the {what} hook reaches Fleetlayer"),
        };
        return (subject, summary);
    }
    if kind == "workflow_run"
        && let (Some(subj), Some(sha)) = (&subject, s("/workflow_run/head_sha"))
    {
        // `CI failure on owner/repo@main 1a2b3c4 "Commit title" <run URL>`
        let mut summary = format!(
            "{} {} on {subj} {}",
            s("/workflow_run/name").unwrap_or("workflow"),
            match s("/action") {
                Some("completed") => s("/workflow_run/conclusion").unwrap_or("completed"),
                other => other.unwrap_or("updated"),
            },
            &sha[..sha.len().min(7)],
        );
        if let Some(m) = s("/workflow_run/head_commit/message") {
            summary.push_str(&format!(" \"{}\"", first_line(m)));
        }
        if let Some(url) = s("/workflow_run/html_url") {
            summary.push_str(&format!(" {url}"));
        }
        return (subject, summary);
    }
    let action = s("/action");
    let conclusion =
        s("/check_suite/conclusion").or_else(|| s("/check_run/conclusion")).or_else(|| s("/workflow_run/conclusion"));
    let name = s("/workflow_run/name").or_else(|| s("/check_run/name")).or_else(|| s("/check_suite/app/slug"));
    let mut summary = kind.to_string();
    for part in [name, action, conclusion].into_iter().flatten() {
        summary.push(' ');
        summary.push_str(part);
    }
    if let Some(subj) = &subject {
        summary.push_str(&format!(" on {subj}"));
    }
    (subject, summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alertmanager_gives_one_event_per_alert_firing_and_resolved() {
        let body = br#"{"version":"4","groupKey":"{}:{}","status":"firing","receiver":"fleetlayer","alerts":[
            {"status":"firing","labels":{"alertname":"HighMemory","severity":"warning","namespace":"talira"},
             "annotations":{"summary":"Memory above 90% on app-1"},"startsAt":"2026-11-25T08:00:00Z","fingerprint":"abc"},
            {"status":"resolved","labels":{"alertname":"PodCrashLooping","severity":"critical"},
             "annotations":{"description":"web restarted 5 times"},"startsAt":"2026-11-25T07:00:00Z","fingerprint":"def"}]}"#;
        let q = HashMap::new();
        let e = alertmanager_events("alerts", &q, body, false).unwrap();
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].summary, "[FIRING] HighMemory (warning, talira): Memory above 90% on app-1");
        assert_eq!(e[1].summary, "[RESOLVED] PodCrashLooping (critical): web restarted 5 times");
        assert_eq!(e[0].dedupe_key.as_deref(), Some("alertmanager:abc:firing:2026-11-25T08:00:00Z"));
        assert_ne!(e[0].dedupe_key, e[1].dedupe_key);
        assert_eq!(e[0].subject.as_deref(), Some("HighMemory"));
        assert_eq!(e[0].kind, "alertmanager.alert");
        assert_eq!(e[0].body["receiver"], "fleetlayer");
        assert_eq!(e[0].body["labels"]["namespace"], "talira");

        let by_label = HashMap::from([("subject_label".to_string(), "namespace".to_string())]);
        assert_eq!(
            alertmanager_events("alerts", &by_label, body, false).unwrap()[0].subject.as_deref(),
            Some("talira")
        );
        let joined = HashMap::from([("subject_label".to_string(), "namespace, alertname".to_string())]);
        let e = alertmanager_events("alerts", &joined, body, false).unwrap();
        assert_eq!(e[0].subject.as_deref(), Some("talira/HighMemory"));
        // A label the alert lacks is left out.
        assert_eq!(e[1].subject.as_deref(), Some("PodCrashLooping"));
        let fixed = HashMap::from([("subject".to_string(), "monitoring".to_string())]);
        assert_eq!(
            alertmanager_events("alerts", &fixed, body, false).unwrap()[1].subject.as_deref(),
            Some("monitoring")
        );
    }

    #[test]
    fn only_alertmanagers_body_or_kind_is_read_as_alerts() {
        let q = HashMap::new();
        let other = br#"{"alerts":[{"status":"firing"}],"text":"from something else"}"#;
        assert!(alertmanager_events("alerts", &q, other, false).is_none(), "alerts[] alone isn't enough");
        let asked = HashMap::from([("kind".to_string(), "alertmanager".to_string())]);
        assert_eq!(alertmanager_events("alerts", &asked, other, false).unwrap().len(), 1);
        assert!(alertmanager_events("alerts", &asked, b"not json", false).is_none());
        assert!(alertmanager_events("alerts", &q, br#"{"message":"backup failed"}"#, false).is_none());
    }

    const SHA: &str = "1a2b3c4d5e6f70811a2b3c4d5e6f70811a2b3c4d";

    pub(in crate::hooks) fn run(workflow: &str, id: i64, action: &str, conclusion: Option<&str>) -> Value {
        serde_json::json!({"action": action, "repository": {"full_name": "fleetlayer/fleetlayer"},
            "workflow_run": {"id": id, "name": workflow, "head_branch": "main", "head_sha": SHA, "run_attempt": 1,
                "conclusion": conclusion, "event": "push", "html_url": format!("https://github.com/fleetlayer/fleetlayer/actions/runs/{id}"),
                "head_commit": {"message": "Fix the thing\n\nA long body."}}})
    }

    fn github_headers(delivery: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("x-github-event", "workflow_run".parse().unwrap());
        h.insert("x-github-delivery", delivery.parse().unwrap());
        h
    }

    #[test]
    fn a_github_workflow_run_names_its_branch_commit_and_run() {
        let body = run("CI", 7, "completed", Some("failure"));
        let e = to_event("ci", &github_headers("abc"), &HashMap::new(), body.to_string().as_bytes());
        assert_eq!(e.kind, "github.workflow_run");
        assert_eq!(e.subject.as_deref(), Some("fleetlayer/fleetlayer@main"));
        assert_eq!(
            e.summary,
            "CI failure on fleetlayer/fleetlayer@main 1a2b3c4 \"Fix the thing\" https://github.com/fleetlayer/fleetlayer/actions/runs/7"
        );
        assert_eq!(e.dedupe_key.as_deref(), Some("github:abc"));
        assert_eq!(e.body["commit"], "Fix the thing");
        assert!(e.body.get("workflow_run").is_none(), "only what a session needs is kept");
        let r = commit_run(&e).unwrap();
        assert_eq!(
            (r.repo.as_str(), r.sha.as_str(), r.run_id, r.status.as_str()),
            ("fleetlayer/fleetlayer", SHA, 7, "completed")
        );

        let e = to_event(
            "ci",
            &github_headers("abd"),
            &HashMap::new(),
            run("CI", 7, "in_progress", None).to_string().as_bytes(),
        );
        assert!(e.summary.starts_with("CI in_progress on fleetlayer/fleetlayer@main 1a2b3c4"), "{}", e.summary);
    }

    #[test]
    fn a_ping_never_passes_on_the_endpoints_url() {
        const SECRET: &str = "5f0c9a1e7b2d4c6f8a0b1c2d3e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b9c0d1e2f";
        // The shape of a real ping to a repository hook (identifiers and the secret made up).
        let body = serde_json::json!({
            "zen": "Keep it logically awesome.",
            "hook_id": 717540000,
            "hook": {"type": "Repository", "id": 717540000, "name": "web", "active": true, "events": ["workflow_run"],
                "config": {"content_type": "json", "insecure_ssl": "0", "secret": "********",
                    "url": format!("https://hooks.example.com/hooks/0011223344556677/{SECRET}")},
                "updated_at": "2026-11-27T10:44:52Z", "created_at": "2026-11-27T10:44:52Z",
                "url": "https://api.github.com/repos/fleetlayer/fleetlayer/hooks/717540000",
                "test_url": "https://api.github.com/repos/fleetlayer/fleetlayer/hooks/717540000/test",
                "ping_url": "https://api.github.com/repos/fleetlayer/fleetlayer/hooks/717540000/pings",
                "deliveries_url": "https://api.github.com/repos/fleetlayer/fleetlayer/hooks/717540000/deliveries",
                "last_response": {"code": null, "status": "unused", "message": null}},
            "repository": {"id": 1, "name": "fleetlayer", "full_name": "fleetlayer/fleetlayer",
                "html_url": "https://github.com/fleetlayer/fleetlayer"},
            "sender": {"login": "someone", "id": 2}
        });
        let mut h = HeaderMap::new();
        h.insert("x-github-event", "ping".parse().unwrap());
        h.insert("x-github-delivery", "p1".parse().unwrap());
        let mut e = to_event("ci", &h, &HashMap::new(), body.to_string().as_bytes());
        redact_event(&mut e, SECRET);
        assert_eq!(
            e.summary,
            "GitHub's webhook ping: the Repository hook for fleetlayer/fleetlayer reaches Fleetlayer"
        );
        assert_eq!(e.body, Value::Null, "a ping delivers its summary only");
        let text = crate::route::render_event(&e, "github webhook", "t");
        assert!(!text.contains(SECRET) && !text.contains("/hooks/"), "{text}");
    }

    #[test]
    fn the_endpoint_secret_is_redacted_from_anything_delivered() {
        const SECRET: &str = "abcdef0123456789";
        let body = serde_json::json!({"message": format!("see https://x.example/hooks/id/{SECRET}"),
            "nested": [{"u": format!("{SECRET}{SECRET}")}]});
        let mut e = to_event("alerts", &HeaderMap::new(), &HashMap::new(), body.to_string().as_bytes());
        redact_event(&mut e, SECRET);
        let all = format!("{} {} {:?}", e.summary, e.body, e.subject);
        assert!(!all.contains(SECRET), "{all}");
        assert!(e.summary.ends_with("/hooks/id/[redacted]"), "{}", e.summary);

        // Another GitHub event: a short body, not the raw payload.
        let mut h = HeaderMap::new();
        h.insert("x-github-event", "check_run".parse().unwrap());
        let body = serde_json::json!({"action": "completed", "repository": {"full_name": "o/r"},
            "check_run": {"name": "lint", "conclusion": "failure", "head_sha": "abc", "html_url": "https://github.com/o/r/runs/1",
                "check_suite": {"head_branch": "fix"}, "output": {"text": "a long log"}}});
        let e = to_event("ci", &h, &HashMap::new(), body.to_string().as_bytes());
        assert_eq!(
            e.body,
            serde_json::json!({"event": "check_run", "action": "completed", "repository": "o/r",
            "branch": "fix", "sha": "abc", "conclusion": "failure", "url": "https://github.com/o/r/runs/1"})
        );
    }

    #[test]
    fn commit_subjects() {
        assert_eq!(commit_subject(&format!("o/r@{SHA}")), Some(("o/r", SHA)));
        assert_eq!(commit_subject("o/r@main"), None);
        assert_eq!(commit_subject("o/r@1a2b3c4"), None, "a short sha isn't a commit subscription");
        assert_eq!(commit_subject(&format!("o/r@{}", SHA.to_uppercase())), None);
    }

    #[test]
    fn a_generic_webhook_uses_its_fields_or_its_text() {
        let q: HashMap<String, String> = [("subject".to_string(), "disk".to_string())].into();
        let e = to_event("alerts", &HeaderMap::new(), &q, br#"{"message":"disk 95% on server","kind":"alert"}"#);
        assert_eq!(
            (e.kind.as_str(), e.summary.as_str(), e.subject.as_deref()),
            ("alert", "disk 95% on server", Some("disk"))
        );
        let e = to_event("alerts", &HeaderMap::new(), &HashMap::new(), b"plain text alert");
        assert_eq!(e.summary, "plain text alert");
        assert_eq!(e.body, Value::String("plain text alert".into()));
    }

    /// The whole path from a request to `receive` to a session, with a fake node that answers deliveries and parses.
    mod received {
        use std::sync::Arc;
        use std::time::Duration;

        use async_trait::async_trait;
        use axum::body::Bytes;
        use axum::extract::{Path, Query, State};
        use fleetlayer_plugin::{Handler, Peer};
        use serde_json::{Value, json};
        use tokio::sync::{Mutex as AsyncMutex, mpsc};

        use super::*;
        use crate::link::NodeConn;

        /// A node that keeps every delivery's text and answers `link/parse` with what `parse` holds: events, or an
        /// error.
        #[derive(Default)]
        struct Node {
            got: AsyncMutex<Vec<String>>,
            parse: AsyncMutex<Option<Result<Value, String>>>,
            parsed: AsyncMutex<Vec<Value>>,
        }

        #[async_trait]
        impl Handler for Node {
            async fn request(&self, _peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
                if method == fleetlayer_protocol::link::method::PARSE {
                    self.parsed.lock().await.push(p);
                    return match self.parse.lock().await.clone() {
                        Some(Ok(v)) => Ok(v),
                        Some(Err(e)) => Err(RpcError::refused(format!("the parser failed: {e}"))),
                        None => Err(RpcError::not_here("no parser here")),
                    };
                }
                self.got.lock().await.push(p["text"].as_str().unwrap_or_default().to_string());
                Ok(json!({"via": "harness_channel"}))
            }
        }

        struct Nothing;
        #[async_trait]
        impl Handler for Nothing {
            async fn request(&self, _peer: &Peer, method: &str, _p: Value) -> Result<Value, RpcError> {
                Err(RpcError::method_not_found(method))
            }
        }

        async fn fleet() -> (Arc<App>, Arc<Node>) {
            let app = Arc::new(App {
                db: db::open_memory().await.unwrap(),
                links: Default::default(),
                hook_limits: Default::default(),
                admin_token_hash: Default::default(),
                streams: Default::default(),
                authz: Default::default(),
                audit: crate::audit::Audit::new(None),
            });
            db::enrol(&app.db, "default", "infra").await.unwrap();
            let (a_tx, a_rx) = mpsc::channel(64);
            let (b_tx, b_rx) = mpsc::channel(64);
            let node = Arc::new(Node::default());
            let (control_side, _) = fleetlayer_plugin::connect_frames(a_rx, b_tx, Arc::new(Nothing));
            let (node_side, _) = fleetlayer_plugin::connect_frames(b_rx, a_tx, node.clone());
            std::mem::forget(node_side);
            app.links
                .nodes
                .lock()
                .await
                .insert(("default".into(), "infra".into()), NodeConn { peer: control_side, conn: 0 });
            db::set_fallback(&app.db, "default", "alerts", Some("owner@infra")).await.unwrap();
            (app, node)
        }

        async fn post(app: &Arc<App>, id: &str, secret: &str, headers: HeaderMap, body: &[u8]) -> StatusCode {
            receive(
                State(app.clone()),
                Path((id.to_string(), secret.to_string())),
                Query(HashMap::new()),
                headers,
                Bytes::copy_from_slice(body),
            )
            .await
            .status()
        }

        /// The texts delivered by now, waiting a little for the background delivery.
        async fn delivered(node: &Node, want: usize) -> Vec<String> {
            for _ in 0..100 {
                if node.got.lock().await.len() >= want {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            std::mem::take(&mut *node.got.lock().await)
        }

        #[tokio::test]
        async fn a_signed_endpoint_refuses_unsigned_deliveries() {
            let (app, node) = fleet().await;
            let (e, secret) =
                db::add_endpoint(&app.db, "default", "circleci", "alerts", Some("shh"), false).await.unwrap();
            let body = br#"{"message":"forged"}"#;
            assert_eq!(post(&app, &e.id, &secret, HeaderMap::new(), body).await, StatusCode::UNAUTHORIZED);
            let mut bad = HeaderMap::new();
            bad.insert("circleci-signature", "v1=00".parse().unwrap());
            assert_eq!(post(&app, &e.id, &secret, bad, body).await, StatusCode::UNAUTHORIZED);
            assert_eq!(post(&app, &e.id, "wrong", HeaderMap::new(), body).await, StatusCode::NOT_FOUND);
            assert!(delivered(&node, 1).await.is_empty());
            use hmac::{Hmac, KeyInit, Mac};
            let mut m = <Hmac<sha2::Sha256> as KeyInit>::new_from_slice(b"shh").unwrap();
            m.update(body);
            let mut good = HeaderMap::new();
            good.insert(
                "circleci-signature",
                format!("v1={}", hex::encode(m.finalize().into_bytes())).parse().unwrap(),
            );
            assert_eq!(post(&app, &e.id, &secret, good, body).await, StatusCode::OK);
            assert!(delivered(&node, 1).await[0].contains("forged"));
        }

        #[tokio::test]
        async fn alertmanager_templates_and_filters_read_each_alert() {
            let (app, node) = fleet().await;
            let (e, secret) = db::add_endpoint(&app.db, "default", "am", "alerts", None, false).await.unwrap();
            let config = crate::endpoint_config::ConfigChange {
                filters: Some(vec!["labels.severity!=info".into()]),
                subject: Some("{labels.namespace}".into()),
                repeat_key: Some("{fingerprint}:{status}".into()),
                ..Default::default()
            }
            .apply_to(&Default::default())
            .unwrap();
            db::set_endpoint_config(&app.db, "default", &e.id, &config).await.unwrap();
            let body = br#"{"version":"4","groupKey":"g","receiver":"r","alerts":[
                {"status":"firing","labels":{"alertname":"A","severity":"critical","namespace":"talira"},"fingerprint":"a"},
                {"status":"firing","labels":{"alertname":"B","severity":"warning","namespace":"web"},"fingerprint":"b"},
                {"status":"firing","labels":{"alertname":"C","severity":"info","namespace":"web"},"fingerprint":"c"}]}"#;
            assert_eq!(post(&app, &e.id, &secret, HeaderMap::new(), body).await, StatusCode::OK);
            let got = delivered(&node, 2).await;
            assert_eq!(got.len(), 2, "each alert keeps its own key; the info one is filtered: {got:?}");
            assert!(
                got.iter().any(|t| t.contains("Subject: talira")) && got.iter().any(|t| t.contains("Subject: web"))
            );
        }

        #[tokio::test]
        async fn a_parser_reads_deliveries_on_its_node() {
            let (app, node) = fleet().await;
            let (e, secret) = db::add_endpoint(&app.db, "default", "uptime", "alerts", None, false).await.unwrap();
            let config = crate::endpoint_config::ConfigChange { parser: Some("infra".into()), ..Default::default() }
                .apply_to(&Default::default())
                .unwrap();
            db::set_endpoint_config(&app.db, "default", &e.id, &config).await.unwrap();
            let body = format!(r#"{{"monitor":"db","status":"down","url":"https://x/hooks/{}/{secret}"}}"#, e.id);
            let mut h = HeaderMap::new();
            h.insert("authorization", "Bearer nope".parse().unwrap());
            h.insert("x-monitor", "gatus".parse().unwrap());

            // Happy path: the parser's events, on the endpoint's channel, its repeat key the endpoint's.
            *node.parse.lock().await = Some(Ok(json!({"events": [
                {"summary": "db is down", "subject": "db", "kind": "uptime.down", "repeatKey": "db:down",
                 "body": {"monitor": "db"}}]})));
            assert_eq!(post(&app, &e.id, &secret, h.clone(), body.as_bytes()).await, StatusCode::OK);
            let got = delivered(&node, 1).await;
            assert_eq!(got.len(), 1);
            assert!(got[0].contains("(uptime.down) from uptime webhook (parser on infra):"), "{}", got[0]);
            assert!(got[0].contains("\n│ db is down\n"), "the parser's summary, framed as outside data: {}", got[0]);
            let sent = node.parsed.lock().await.pop().unwrap();
            assert_eq!(sent["endpoint"]["label"], "uptime");
            assert_eq!(sent["headers"]["x-monitor"], "gatus");
            assert!(sent["headers"].get("authorization").is_none(), "credentials stay out");
            assert!(!sent.to_string().contains(&secret), "the path secret never reaches the parser");
            // Its repeat key: the same delivery again is a repeat.
            post(&app, &e.id, &secret, h.clone(), body.as_bytes()).await;
            assert!(delivered(&node, 1).await.is_empty());

            // Printing nothing drops the delivery, and is counted.
            *node.parse.lock().await = Some(Ok(json!({"events": []})));
            post(&app, &e.id, &secret, h.clone(), body.as_bytes()).await;
            assert!(delivered(&node, 1).await.is_empty());

            // A crash or timeout: the generic reader's summary goes out, without the body, and the error is kept.
            *node.parse.lock().await = Some(Err("it ran past its 10-second limit and was stopped".into()));
            let mut sender_chose = h.clone();
            sender_chose.insert("x-fleetlayer-subject", "someone-elses".parse().unwrap());
            sender_chose.insert("x-fleetlayer-dedupe", "d1".parse().unwrap());
            let raw = br#"{"kind":"github.workflow_run","disk":"full","token":"raw-secret-ish"}"#;
            post(&app, &e.id, &secret, sender_chose.clone(), raw).await;
            let got = delivered(&node, 1).await;
            assert!(
                got[0].contains(
                    "│ uptime: a delivery came in, and its parser on infra failed: it ran past its 10-second limit and \
                     was stopped"
                ),
                "{}",
                got[0]
            );
            assert!(got[0].contains("Subject: uptime"), "{}", got[0]);
            assert!(
                !got[0].contains("raw-secret-ish") && !got[0].contains("disk"),
                "nothing of the delivery: {}",
                got[0]
            );
            // The sender's retry is the endpoint's repeat, not a second alert.
            post(&app, &e.id, &secret, sender_chose, raw).await;
            assert!(delivered(&node, 1).await.is_empty());
            // An event the parser printed that the control plane refuses is a failure too.
            *node.parse.lock().await = Some(Ok(json!({"events": [{"summary": ""}]})));
            post(&app, &e.id, &secret, h.clone(), br#"{"message":"x"}"#).await;
            assert!(delivered(&node, 1).await[0].contains("failed: an event it printed is refused"));
            // A parser can't pass off a CI result: commit subscriptions act on github.workflow_run.
            *node.parse.lock().await =
                Some(Ok(json!({"events": [{"summary": "CI success", "kind": "github.workflow_run",
                "body": {"repository": "o/r", "sha": "1a2b", "runId": 1, "action": "completed"}}]})));
            post(&app, &e.id, &secret, h.clone(), br#"{"message":"y"}"#).await;
            let got = delivered(&node, 1).await;
            assert!(
                got[0].contains("starts with github., which the control plane acts on or publishes itself"),
                "{}",
                got[0]
            );

            let st = db::find_endpoint(&app.db, "default", "uptime").await.unwrap().parser_stats.unwrap();
            assert_eq!((st.runs, st.drops, st.errors), (7, 1, 4), "a repeat is a kept event, not a drop: {st:?}");
            assert!(
                st.last_error.unwrap().starts_with("an event it printed is refused: its kind"),
                "the last failure was the forged kind"
            );
            let problems = parser_problems(&app.db).await;
            assert!(problems.iter().any(|p| p.contains("endpoint uptime: its parser on infra failed")), "{problems:?}");
        }

        /// A node that answers each parse after a delay set by the delivery (`{"wait": ms, "n": i}`), as a parser that
        /// takes longer on some does.
        #[derive(Default)]
        struct Slow {
            got: AsyncMutex<Vec<String>>,
        }

        #[async_trait]
        impl Handler for Slow {
            async fn request(&self, _peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
                if method == fleetlayer_protocol::link::method::PARSE {
                    tokio::time::sleep(Duration::from_millis(p["body"]["wait"].as_u64().unwrap_or(0))).await;
                    return Ok(json!({"events": [{"summary": format!("event {}", p["body"]["n"])}]}));
                }
                self.got.lock().await.push(p["text"].as_str().unwrap_or_default().to_string());
                Ok(json!({"via": "harness_channel"}))
            }
        }

        #[tokio::test]
        async fn each_endpoints_deliveries_are_published_in_the_order_they_came() {
            let (app, _) = fleet().await;
            let (a_tx, a_rx) = mpsc::channel(64);
            let (b_tx, b_rx) = mpsc::channel(64);
            let slow = Arc::new(Slow::default());
            let (control_side, _) = fleetlayer_plugin::connect_frames(a_rx, b_tx, Arc::new(Nothing));
            let (node_side, _) = fleetlayer_plugin::connect_frames(b_rx, a_tx, slow.clone());
            std::mem::forget(node_side);
            app.links
                .nodes
                .lock()
                .await
                .insert(("default".into(), "infra".into()), NodeConn { peer: control_side, conn: 0 });
            let (e, secret) = db::add_endpoint(&app.db, "default", "uptime", "alerts", None, false).await.unwrap();
            let config = crate::endpoint_config::ConfigChange { parser: Some("infra".into()), ..Default::default() }
                .apply_to(&Default::default())
                .unwrap();
            db::set_endpoint_config(&app.db, "default", &e.id, &config).await.unwrap();
            // The first takes longest: run side by side, it would publish last.
            for (n, wait) in [(1, 300), (2, 0), (3, 100)] {
                let body = json!({"n": n, "wait": wait}).to_string();
                post(&app, &e.id, &secret, HeaderMap::new(), body.as_bytes()).await;
            }
            for _ in 0..100 {
                if slow.got.lock().await.len() >= 3 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            let got = slow.got.lock().await.clone();
            assert_eq!(got.len(), 3);
            let order: Vec<&str> = got
                .iter()
                .map(|t| ["event 1", "event 2", "event 3"].into_iter().find(|n| t.contains(n)).unwrap())
                .collect();
            assert_eq!(order, ["event 1", "event 2", "event 3"]);
        }

        #[tokio::test]
        async fn a_parser_that_drops_everything_for_a_day_shows_in_health() {
            let (app, _node) = fleet().await;
            let (e, _) = db::add_endpoint(&app.db, "default", "quiet", "alerts", None, false).await.unwrap();
            let config = crate::endpoint_config::ConfigChange { parser: Some("infra".into()), ..Default::default() }
                .apply_to(&Default::default())
                .unwrap();
            db::set_endpoint_config(&app.db, "default", &e.id, &config).await.unwrap();
            db::endpoint_hit(&app.db, &e.id).await.unwrap();
            db::parser_ran(&app.db, &e.id, Ok(0)).await.unwrap();
            assert!(parser_problems(&app.db).await.is_empty(), "attached today: not yet");
            sqlx::query("UPDATE endpoints SET parser_since = ? WHERE id = ?")
                .bind(db::now_ms() - 25 * 3600 * 1000)
                .bind(&e.id)
                .execute(&app.db)
                .await
                .unwrap();
            let p = parser_problems(&app.db).await;
            assert!(p.iter().any(|p| p.contains("has dropped every delivery for a day")), "{p:?}");
            db::parser_ran(&app.db, &e.id, Ok(1)).await.unwrap();
            assert!(parser_problems(&app.db).await.is_empty(), "it printed an event today");
        }

        #[tokio::test]
        async fn only_the_owner_node_changes_settings_or_attaches_a_parser() {
            let (app, _node) = fleet().await;
            for n in ["infra", "laptop"] {
                crate::people::agent_admit(&app.db, "default", &format!("*@{n}"), "admin").await.unwrap();
            }
            // An autonomous fleet's policy: the rules decide, nobody is asked.
            crate::authz::store(&app.db, "default", "version: 2\ndefault: allow\nask: []\n").await.unwrap();
            let (e, _) = db::add_endpoint(&app.db, "default", "sentry", "alerts", None, false).await.unwrap();
            let req = |caller: &str, change: Value| fleetlayer_protocol::link::EndpointConfigRequest {
                endpoint: "sentry".into(),
                caller: caller.into(),
                change: Some(change),
            };
            let summary = json!({"summary": "{x}"});
            let r = endpoint_config(&app, "default", "infra", &req("a@infra", summary.clone())).await;
            assert!(r.unwrap_err().message.contains("has no owner"));
            db::set_endpoint_owner(&app.db, "default", &e.id, Some("infra")).await.unwrap();
            let r = endpoint_config(&app, "default", "laptop", &req("a@laptop", summary.clone())).await;
            assert!(r.unwrap_err().message.contains("belongs to node infra"));
            endpoint_config(&app, "default", "infra", &req("a@infra", summary)).await.unwrap();
            let r = endpoint_config(&app, "default", "infra", &req("a@infra", json!({"parser": "laptop"}))).await;
            assert!(r.unwrap_err().message.contains("runs on the node that attaches it"));
            let v =
                endpoint_config(&app, "default", "infra", &req("a@infra", json!({"parser": "infra"}))).await.unwrap();
            assert_eq!(v["endpoint"]["config"]["parser"]["node"], "infra");
            assert_eq!(v["endpoint"]["parserStats"]["runs"], 0);
            // A new owner takes the parser off: the old owner's node would go on reading every delivery.
            db::set_endpoint_owner(&app.db, "default", &e.id, Some("laptop")).await.unwrap();
            assert!(db::find_endpoint(&app.db, "default", "sentry").await.unwrap().config.parser.is_none());
            // Showing needs only `read`.
            let show = fleetlayer_protocol::link::EndpointConfigRequest {
                endpoint: "sentry".into(),
                caller: "b@laptop".into(),
                change: None,
            };
            assert_eq!(endpoint_config(&app, "default", "laptop", &show).await.unwrap()["endpoint"]["label"], "sentry");
            // Labels are unique: the policy grants by label.
            assert!(db::add_endpoint(&app.db, "default", "sentry", "other", None, false).await.is_err());
        }
    }

    pub(in crate::hooks) mod commits {
        use std::sync::Arc;

        use async_trait::async_trait;
        use fleetlayer_plugin::{Handler, Peer};
        use serde_json::{Value, json};
        use tokio::sync::{Mutex as AsyncMutex, mpsc};

        use super::*;
        use crate::link::NodeConn;

        /// A linked node that accepts every delivery, keeping (target name, text). Like a real node, it takes a
        /// delivery ID once: a repeat is answered as delivered and kept nowhere.
        #[derive(Default)]
        pub(in crate::hooks) struct Inbox {
            pub(in crate::hooks) got: AsyncMutex<Vec<(String, String)>>,
            seen: AsyncMutex<std::collections::HashSet<String>>,
            /// Refuse every delivery, as a node that's linked but whose session can't take it.
            pub(in crate::hooks) refuse: std::sync::atomic::AtomicBool,
        }

        #[async_trait]
        impl Handler for Inbox {
            async fn request(&self, _peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
                assert_eq!(method, fleetlayer_protocol::link::method::DELIVER);
                if self.refuse.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(RpcError::internal("the session isn't taking messages now"));
                }
                if !self.seen.lock().await.insert(p["deliveryId"].to_string()) {
                    return Ok(json!({"via": "harness_channel"}));
                }
                self.got.lock().await.push((p["name"].as_str().unwrap().into(), p["text"].as_str().unwrap().into()));
                Ok(json!({"via": "harness_channel"}))
            }
        }

        struct Nothing;
        #[async_trait]
        impl Handler for Nothing {
            async fn request(&self, _peer: &Peer, method: &str, _p: Value) -> Result<Value, RpcError> {
                Err(RpcError::method_not_found(method))
            }
        }

        pub(in crate::hooks) async fn fleet() -> (Arc<App>, Arc<Inbox>, db::Endpoint) {
            let app = Arc::new(App {
                db: db::open_memory().await.unwrap(),
                links: Default::default(),
                hook_limits: Default::default(),
                admin_token_hash: Default::default(),
                streams: Default::default(),
                authz: Default::default(),
                audit: crate::audit::Audit::new(None),
            });
            db::enrol(&app.db, "default", "laptop").await.unwrap();
            // Its sessions belong to the tenant, so their subscriptions (made under their own grant) still deliver.
            crate::people::agent_admit(&app.db, "default", "*@laptop", "admin").await.unwrap();
            let (a_tx, a_rx) = mpsc::channel(64);
            let (b_tx, b_rx) = mpsc::channel(64);
            let inbox = Arc::new(Inbox::default());
            let (control_side, _) = fleetlayer_plugin::connect_frames(a_rx, b_tx, Arc::new(Nothing));
            let (node_side, _) = fleetlayer_plugin::connect_frames(b_rx, a_tx, inbox.clone());
            std::mem::forget(node_side);
            app.links
                .nodes
                .lock()
                .await
                .insert(("default".into(), "laptop".into()), NodeConn { peer: control_side, conn: 0 });
            db::set_fallback(&app.db, "default", "ci", Some("fallback@laptop")).await.unwrap();
            let (endpoint, _) = db::add_endpoint(&app.db, "default", "github", "ci", None, false).await.unwrap();
            (app, inbox, endpoint)
        }

        pub(in crate::hooks) async fn hook(app: &Arc<App>, endpoint: &db::Endpoint, delivery: &str, body: Value) {
            let e = to_event("ci", &github_headers(delivery), &HashMap::new(), body.to_string().as_bytes());
            handle(app.clone(), "default".into(), endpoint.clone(), e, "github webhook".into()).await;
        }

        /// A commit subscription that hears each result (`--each`).
        pub(in crate::hooks) fn sub(target: &str) -> Subscription {
            Subscription {
                channel: "ci".into(),
                subject: Some(format!("fleetlayer/fleetlayer@{SHA}")),
                target: target.into(),
                start: None,
                each: true,
                ..Default::default()
            }
        }

        pub(in crate::hooks) async fn taken(inbox: &Inbox) -> Vec<(String, String)> {
            std::mem::take(&mut *inbox.got.lock().await)
        }

        #[tokio::test]
        async fn a_commit_subscription_hears_every_run_then_ends() {
            let (app, inbox, ep) = fleet().await;
            let r = subscribe(&app, "default", &sub("pusher@laptop"), None).await.unwrap();
            assert_eq!(r["commit"]["pending"], json!([]));
            assert_eq!(r["commit"]["ended"], false, "no runs seen yet: it waits");

            hook(&app, &ep, "d1", run("CI", 1, "requested", None)).await;
            hook(&app, &ep, "d2", run("Site", 2, "requested", None)).await;
            hook(&app, &ep, "d3", run("CI", 1, "in_progress", None)).await;
            assert!(taken(&inbox).await.is_empty(), "only completed runs are delivered");

            hook(&app, &ep, "d4", run("Site", 2, "completed", Some("success"))).await;
            let got = taken(&inbox).await;
            assert_eq!(got.len(), 1);
            assert_eq!(got[0].0, "pusher", "the commit's subscriber, not the fallback");
            assert!(got[0].1.contains("Site success on fleetlayer/fleetlayer@main 1a2b3c4"), "{}", got[0].1);
            assert_eq!(db::subscriptions(&app.db, "default").await.unwrap().len(), 1, "CI is still pending");

            // A late in_progress for the finished run doesn't make it pending again.
            hook(&app, &ep, "d5", run("Site", 2, "in_progress", None)).await;
            hook(&app, &ep, "d6", run("CI", 1, "completed", Some("failure"))).await;
            let got = taken(&inbox).await;
            assert_eq!(got.len(), 1);
            assert!(got[0].1.contains("CI failure"), "{}", got[0].1);
            assert!(db::subscriptions(&app.db, "default").await.unwrap().is_empty(), "every run completed: it ended");

            // GitHub's retry of the same delivery isn't sent twice.
            hook(&app, &ep, "d6", run("CI", 1, "completed", Some("failure"))).await;
            assert!(taken(&inbox).await.is_empty());
            // Another commit's success, with nobody subscribed, is only stored; its failure on the default branch
            // goes to the fallback, and a failure on another branch doesn't.
            let mut other = run("CI", 3, "completed", Some("success"));
            other["workflow_run"]["head_sha"] = json!("ffffffffffffffffffffffffffffffffffffffff");
            hook(&app, &ep, "d7", other.clone()).await;
            assert!(taken(&inbox).await.is_empty(), "a success nobody waited for goes nowhere");
            other["workflow_run"]["id"] = json!(4);
            other["workflow_run"]["conclusion"] = json!("failure");
            other["repository"]["default_branch"] = json!("main");
            hook(&app, &ep, "d8", other.clone()).await;
            assert_eq!(taken(&inbox).await[0].0, "fallback");
            other["workflow_run"]["id"] = json!(5);
            other["workflow_run"]["head_branch"] = json!("feature");
            hook(&app, &ep, "d9", other).await;
            assert!(taken(&inbox).await.is_empty(), "another branch's failure nobody waited for goes nowhere");
        }

        /// sc-10217: a repository's failure nobody subscribes to goes to the fallback for its subjects (the session
        /// that owns the repository), before the channel's own, saying why; the closest pattern wins.
        #[tokio::test]
        async fn a_subject_fallback_takes_failures_on_its_subjects_before_the_channel_fallback() {
            let (app, inbox, ep) = fleet().await;
            crate::unheard::set_subject_fallback(&app.db, "default", "ci", "fleetlayer/*", Some("owner@laptop"))
                .await
                .unwrap();
            crate::unheard::set_subject_fallback(&app.db, "default", "ci", "other/*", Some("stranger@laptop"))
                .await
                .unwrap();
            let mut failed = run("CI", 1, "completed", Some("failure"));
            failed["repository"]["default_branch"] = json!("main");
            hook(&app, &ep, "d1", failed.clone()).await;
            let got = taken(&inbox).await;
            assert_eq!(got.iter().map(|g| g.0.as_str()).collect::<Vec<_>>(), ["owner"], "{got:?}");
            assert!(got[0].1.contains("the fallback for the subjects matching `fleetlayer/*`"), "{}", got[0].1);

            // The repository itself is a closer pattern than its owner's prefix.
            crate::unheard::set_subject_fallback(
                &app.db,
                "default",
                "ci",
                "fleetlayer/fleetlayer",
                Some("repo@laptop"),
            )
            .await
            .unwrap();
            failed["workflow_run"]["id"] = json!(2);
            hook(&app, &ep, "d2", failed.clone()).await;
            assert_eq!(taken(&inbox).await[0].0, "repo");

            // A green run still reaches no fallback.
            let mut green = failed.clone();
            green["workflow_run"]["id"] = json!(3);
            green["workflow_run"]["conclusion"] = json!("success");
            hook(&app, &ep, "d3", green).await;
            assert!(taken(&inbox).await.is_empty());

            // Without them, the channel's own fallback takes it again.
            for p in ["fleetlayer/fleetlayer", "fleetlayer/*"] {
                crate::unheard::set_subject_fallback(&app.db, "default", "ci", p, None).await.unwrap();
            }
            failed["workflow_run"]["id"] = json!(4);
            hook(&app, &ep, "d4", failed).await;
            let got = taken(&inbox).await;
            assert_eq!(got[0].0, "fallback");
            assert!(!got[0].1.contains("Nobody subscribes"), "a channel's fallback gets no line: {}", got[0].1);
        }

        #[tokio::test]
        async fn a_subscription_after_the_results_gets_them_at_once() {
            let (app, inbox, ep) = fleet().await;
            hook(&app, &ep, "d1", run("CI", 1, "requested", None)).await;
            hook(&app, &ep, "d2", run("Site", 2, "requested", None)).await;
            hook(&app, &ep, "d3", run("Site", 2, "completed", Some("success"))).await;
            assert!(taken(&inbox).await.is_empty(), "nobody had subscribed yet, and the fallback takes only failures");

            let r = subscribe(&app, "default", &sub("pusher@laptop"), None).await.unwrap();
            assert_eq!(r["commit"]["pending"], json!(["CI"]));
            assert_eq!(r["commit"]["ended"], false);
            assert_eq!(r["commit"]["delivered"][0]["ok"], true);
            let got = taken(&inbox).await;
            assert_eq!(got.len(), 1);
            assert_eq!(got[0].0, "pusher");
            assert!(got[0].1.contains("Site success"), "{}", got[0].1);

            hook(&app, &ep, "d4", run("CI", 1, "completed", Some("success"))).await;
            assert_eq!(taken(&inbox).await[0].0, "pusher");

            // Everything finished before this one subscribed: both results now, then it waits only for a re-run,
            // and ends quietly when none starts.
            let r = subscribe(&app, "default", &sub("late@laptop"), None).await.unwrap();
            assert_eq!(r["commit"]["rerunGrace"], true);
            assert_eq!(r["commit"]["waitSecs"], RERUN_GRACE_SECS);
            assert_eq!(r["commit"]["delivered"].as_array().unwrap().len(), 2);
            let got = taken(&inbox).await;
            assert_eq!(got.iter().filter(|(t, _)| t == "late").count(), 2);
            let later = db::now_ms() + RERUN_GRACE_SECS as i64 * 1000 + 1000;
            assert_eq!(expire_commit_subscriptions(&app, later).await.unwrap(), 0, "nothing to tell");
            assert!(taken(&inbox).await.is_empty());
            assert!(db::subscriptions(&app.db, "default").await.unwrap().is_empty());
        }

        /// A run whose start never reached the control plane (its delivery failed while it restarted) and which is
        /// queued behind another of its workflow says nothing until it starts: a subscription told nothing was
        /// pending would end without it. The runs GitHub still has going, read by the node, are waited for too, and
        /// what a webhook said of a run always wins over them (sc-11846).
        #[tokio::test]
        async fn runs_github_still_has_going_are_waited_for_though_their_start_was_never_heard() {
            let (app, inbox, ep) = fleet().await;
            hook(&app, &ep, "d1", run("Lint", 2, "requested", None)).await;
            hook(&app, &ep, "d2", run("Lint", 2, "completed", Some("success"))).await;
            let lost = |workflow: &str, id: i64, status: &str| Running {
                run_id: id,
                workflow: workflow.into(),
                attempt: 1,
                status: status.into(),
            };
            let r = subscribe(&app, "default", &sub("pusher@laptop"), None).await.unwrap();
            assert_eq!(r["commit"]["rerunGrace"], true, "nothing known pending: {r}");
            taken(&inbox).await;

            // The node asks GitHub, which has CI queued and Lint (a stale read) not finished: CI is pending, and Lint
            // stays the completed run the webhook said it was.
            let seen = [lost("CI", 1, "queued"), lost("Lint", 2, "in_progress")];
            let r = subscribe_seeing(&app, "default", &sub("pusher@laptop"), None, &seen).await.unwrap();
            assert_eq!(r["commit"]["pending"], json!(["CI"]), "{r}");
            assert_eq!(r["commit"]["rerunGrace"], false);
            assert_eq!(r["commit"]["waitSecs"], COMMIT_WITHIN_SECS);

            // CI's own result, when it comes, ends the subscription as ever.
            hook(&app, &ep, "d3", run("CI", 1, "completed", Some("success"))).await;
            let got = taken(&inbox).await;
            assert!(got.iter().any(|(t, m)| t == "pusher" && m.contains("CI")), "{got:?}");

            // What isn't a run's state, or too many, is refused.
            for bad in [
                vec![lost("CI", 1, "completed")],
                vec![lost("", 1, "queued")],
                vec![lost("CI", 0, "queued")],
                vec![lost("CI", 1, "queued"); RUNNING_MAX + 1],
            ] {
                assert!(subscribe_seeing(&app, "default", &sub("pusher@laptop"), None, &bad).await.is_err());
            }
        }

        /// Other apps' check suites for the commit completing first (a runner's, a review app's) reach a commit
        /// subscription but don't end it: only the commit's workflow runs do, so the run that comes after them is
        /// delivered too.
        #[tokio::test]
        async fn other_apps_check_suites_first_dont_end_a_commit_subscription() {
            let (app, inbox, ep) = fleet().await;
            subscribe(&app, "default", &sub("pusher@laptop"), None).await.unwrap();
            for (i, (slug, conclusion)) in
                [("blacksmith-sh", "skipped"), ("visualci-com", "success")].iter().enumerate()
            {
                let suite = json!({"action": "completed", "repository": {"full_name": "fleetlayer/fleetlayer"},
                    "check_suite": {"head_branch": "main", "head_sha": SHA, "conclusion": conclusion,
                        "app": {"slug": slug}}});
                gh(&app, &ep, "check_suite", &format!("s{i}"), suite).await;
            }
            assert_eq!(taken(&inbox).await.len(), 2, "both suites heard");
            assert_eq!(db::subscriptions(&app.db, "default").await.unwrap().len(), 1, "still waiting");
            hook(&app, &ep, "w1", run("CI", 1, "completed", Some("success"))).await;
            let got = taken(&inbox).await;
            assert_eq!(got.len(), 1, "{got:?}");
            assert!(got[0].1.contains("CI success"), "{}", got[0].1);
            assert!(db::subscriptions(&app.db, "default").await.unwrap().is_empty(), "ended by the run");
        }

        /// A commit's last result that doesn't reach its session (the control plane restarting, the node away) doesn't
        /// end the session's subscription: it's tried again each minute while the subscription's wait lasts, and the
        /// subscription ends once it gets through. Another session that got it is done at once.
        #[tokio::test]
        async fn a_last_result_that_misses_its_session_is_tried_again() {
            let (app, inbox, ep) = fleet().await;
            subscribe(&app, "default", &sub("pusher@laptop"), None).await.unwrap();
            subscribe(&app, "default", &sub("other@laptop"), None).await.unwrap();
            hook(&app, &ep, "r1", run("CI", 1, "requested", None)).await;
            inbox.refuse.store(true, std::sync::atomic::Ordering::SeqCst);
            hook(&app, &ep, "r2", run("CI", 1, "completed", Some("success"))).await;
            assert!(taken(&inbox).await.is_empty(), "neither got it");
            let left = db::subscriptions(&app.db, "default").await.unwrap();
            assert_eq!(left.len(), 2, "both stay, to be tried again: {left:?}");

            // Still refused a minute later: tried, kept for another try, nothing told.
            let t1 = db::now_ms() + COMMIT_RETRY_SECS * 1000 + 1000;
            assert_eq!(expire_commit_subscriptions(&app, t1).await.unwrap(), 0);
            assert_eq!(db::subscriptions(&app.db, "default").await.unwrap().len(), 2);

            // Back: the result arrives, once each, and the subscriptions end.
            inbox.refuse.store(false, std::sync::atomic::Ordering::SeqCst);
            let t2 = t1 + COMMIT_RETRY_SECS * 1000 + 1000;
            assert_eq!(expire_commit_subscriptions(&app, t2).await.unwrap(), 0);
            let mut got = taken(&inbox).await;
            got.sort();
            assert_eq!(got.iter().map(|g| g.0.as_str()).collect::<Vec<_>>(), ["other", "pusher"], "{got:?}");
            assert!(got[0].1.contains("CI success"), "{}", got[0].1);
            assert!(db::subscriptions(&app.db, "default").await.unwrap().is_empty());
            let t3 = t2 + COMMIT_RETRY_SECS * 1000 + 1000;
            assert_eq!(expire_commit_subscriptions(&app, t3).await.unwrap(), 0);
            assert!(taken(&inbox).await.is_empty(), "not sent twice");
            let missed = db::missed_events(&app.db, "default", "pusher@laptop", None, false, true, 10).await.unwrap();
            assert!(missed.is_empty(), "it got through, so it isn't missed: {missed:?}");

            // One that never gets back stops being tried once its wait is over.
            subscribe(&app, "default", &sub("gone@laptop"), None).await.unwrap();
            inbox.refuse.store(true, std::sync::atomic::Ordering::SeqCst);
            hook(&app, &ep, "r3", rerun("CI", 1, 2, "requested", None)).await;
            hook(&app, &ep, "r4", rerun("CI", 1, 2, "completed", Some("failure"))).await;
            assert_eq!(db::subscriptions(&app.db, "default").await.unwrap().len(), 1);
            let after_wait = db::now_ms() + COMMIT_WITHIN_SECS as i64 * 1000 + 1000;
            expire_commit_subscriptions(&app, after_wait).await.unwrap();
            assert!(db::subscriptions(&app.db, "default").await.unwrap().is_empty(), "given up after its wait");
        }

        /// A re-run's attempt.
        fn rerun(workflow: &str, id: i64, attempt: i64, action: &str, conclusion: Option<&str>) -> Value {
            let mut r = run(workflow, id, action, conclusion);
            r["workflow_run"]["run_attempt"] = json!(attempt);
            r
        }

        /// `gh run rerun`, then subscribe: the re-run's start may reach the control plane after the subscription,
        /// which then finds only the first attempt's result. It still hears the re-run (sc-8180).
        #[tokio::test]
        async fn a_subscription_just_before_a_rerun_starts_hears_it() {
            let (app, inbox, ep) = fleet().await;
            hook(&app, &ep, "d1", run("CI", 1, "completed", Some("cancelled"))).await;
            taken(&inbox).await;
            let r = subscribe(&app, "default", &sub("pusher@laptop"), Some(20 * 60)).await.unwrap();
            assert_eq!(r["commit"]["pending"], json!([]));
            assert_eq!(r["commit"]["rerunGrace"], true);
            assert!(taken(&inbox).await[0].1.contains("CI cancelled"));

            hook(&app, &ep, "d2", rerun("CI", 1, 2, "requested", None)).await;
            // The re-run waits its whole time, not only the grace.
            let past_grace = db::now_ms() + RERUN_GRACE_SECS as i64 * 1000 + 1000;
            assert_eq!(expire_commit_subscriptions(&app, past_grace).await.unwrap(), 0);
            assert_eq!(db::subscriptions(&app.db, "default").await.unwrap().len(), 1, "still waiting for attempt 2");

            hook(&app, &ep, "d3", rerun("CI", 1, 2, "completed", Some("success"))).await;
            let got = taken(&inbox).await;
            assert_eq!(got.len(), 1);
            assert_eq!(got[0].0, "pusher");
            assert!(got[0].1.contains("CI success"), "{}", got[0].1);
            assert!(db::subscriptions(&app.db, "default").await.unwrap().is_empty(), "attempt 2 completed: ended");
        }

        /// A result that never comes (its delivery failed while the control plane restarted, and GitHub doesn't
        /// retry): past its deadline the session is told, with how to check, and the subscription ends (sc-8180).
        #[tokio::test]
        async fn a_commit_subscription_with_no_result_by_its_deadline_is_told_and_ends() {
            let (app, inbox, ep) = fleet().await;
            let r = subscribe(&app, "default", &sub("pusher@laptop"), Some(17 * 60)).await.unwrap();
            assert_eq!(r["commit"]["waitSecs"], 17 * 60);
            hook(&app, &ep, "d1", run("CI", 1, "requested", None)).await;
            hook(&app, &ep, "d2", run("Site", 2, "requested", None)).await;
            hook(&app, &ep, "d3", run("Site", 2, "completed", Some("success"))).await;
            taken(&inbox).await;

            let before = db::now_ms() + 16 * 60 * 1000;
            assert_eq!(expire_commit_subscriptions(&app, before).await.unwrap(), 0, "not yet");
            let after = db::now_ms() + 18 * 60 * 1000;
            assert_eq!(expire_commit_subscriptions(&app, after).await.unwrap(), 1);
            let got = taken(&inbox).await;
            assert_eq!(got.len(), 1);
            assert_eq!(got[0].0, "pusher");
            let t = &got[0].1;
            assert!(
                t.contains("No ci result for fleetlayer/fleetlayer@1a2b3c4 within 17 minutes (CI still pending"),
                "{t}"
            );
            assert!(t.contains(&format!("gh api \"repos/fleetlayer/fleetlayer/actions/runs?head_sha={SHA}\"")), "{t}");
            assert!(db::subscriptions(&app.db, "default").await.unwrap().is_empty());
            // The lost result, if it comes after all, goes to the fallback when it's a failure on main.
            let mut late = run("CI", 1, "completed", Some("failure"));
            late["repository"]["default_branch"] = json!("main");
            hook(&app, &ep, "d4", late).await;
            assert_eq!(taken(&inbox).await[0].0, "fallback");

            // No runs at all: said so, with the default wait.
            let other = format!("fleetlayer/fleetlayer@{}", "f".repeat(40));
            let s = Subscription { subject: Some(other), ..sub("pusher@laptop") };
            let r = subscribe(&app, "default", &s, None).await.unwrap();
            assert_eq!(r["commit"]["waitSecs"], COMMIT_WITHIN_SECS);
            let after = db::now_ms() + COMMIT_WITHIN_SECS as i64 * 1000 + 1000;
            assert_eq!(expire_commit_subscriptions(&app, after).await.unwrap(), 1);
            let t = &taken(&inbox).await[0].1;
            assert!(t.contains("within 45 minutes (no runs seen for it at all)"), "{t}");
        }

        #[tokio::test]
        async fn branch_subscriptions_still_hear_their_branch() {
            let (app, inbox, ep) = fleet().await;
            let branch = Subscription {
                channel: "ci".into(),
                subject: Some("fleetlayer/fleetlayer@main".into()),
                target: "watcher@laptop".into(),
                start: None,
                ..Default::default()
            };
            subscribe(&app, "default", &branch, None).await.unwrap();
            subscribe(&app, "default", &sub("pusher@laptop"), None).await.unwrap();
            hook(&app, &ep, "d1", run("CI", 1, "completed", Some("success"))).await;
            let mut names: Vec<String> = taken(&inbox).await.into_iter().map(|(t, _)| t).collect();
            names.sort();
            assert_eq!(names, ["pusher", "watcher"]);
            let left = db::subscriptions(&app.db, "default").await.unwrap();
            assert_eq!(left, vec![branch], "the commit's ended, the branch's stays");
        }

        /// Any GitHub event, as GitHub's webhook sends it.
        async fn gh(app: &Arc<App>, endpoint: &db::Endpoint, kind: &str, delivery: &str, body: Value) {
            let mut h = github_headers(delivery);
            h.insert("x-github-event", kind.parse().unwrap());
            let e = to_event("ci", &h, &HashMap::new(), body.to_string().as_bytes());
            handle(app.clone(), "default".into(), endpoint.clone(), e, "github webhook".into()).await;
        }

        fn subscription(subject: &str, target: &str) -> Subscription {
            Subscription {
                channel: "ci".into(),
                subject: Some(subject.into()),
                target: target.into(),
                start: None,
                ..Default::default()
            }
        }

        fn pr_event(action: &str, merged: bool) -> Value {
            json!({"action": action, "repository": {"full_name": "fleetlayer/fleetlayer"}, "sender": {"login": "alice"},
                "pull_request": {"number": 12, "title": "Fix the login form", "merged": merged,
                    "head": {"ref": "fix-login", "sha": SHA}, "html_url": "https://github.com/fleetlayer/fleetlayer/pull/12"}})
        }

        /// A pull request's branch subscribers and its own (`owner/repo#12`) hear its reviews, comments and merge; a
        /// comment, whose event names no branch, finds it from the pull request's events; the merge ends `#12`.
        #[tokio::test]
        async fn a_pull_requests_reviews_comments_and_merge_reach_its_subscribers() {
            let (app, inbox, ep) = fleet().await;
            subscribe(&app, "default", &subscription("fleetlayer/fleetlayer@fix-login", "brancher@laptop"), None)
                .await
                .unwrap();
            subscribe(&app, "default", &subscription("fleetlayer/fleetlayer#12", "reviewer@laptop"), None)
                .await
                .unwrap();

            gh(&app, &ep, "pull_request", "p1", pr_event("opened", false)).await;
            let mut got = taken(&inbox).await;
            got.sort();
            assert_eq!(got.len(), 2, "once each: {got:?}");
            assert!(
                got[0].1.contains("PR #12 opened on fleetlayer/fleetlayer@fix-login \"Fix the login form\" by alice"),
                "{}",
                got[0].1
            );

            let review = json!({"action": "submitted", "repository": {"full_name": "fleetlayer/fleetlayer"},
                "review": {"state": "changes_requested", "user": {"login": "bob"}, "body": "Please add a test",
                    "html_url": "https://github.com/fleetlayer/fleetlayer/pull/12#pullrequestreview-1"},
                "pull_request": {"number": 12, "title": "Fix the login form", "head": {"ref": "fix-login", "sha": SHA}}});
            gh(&app, &ep, "pull_request_review", "p2", review).await;
            let got = taken(&inbox).await;
            assert_eq!(got.len(), 2);
            assert!(
                got[0].1.contains("Review changes_requested by bob on fleetlayer/fleetlayer#12 (fix-login)"),
                "{}",
                got[0].1
            );
            assert!(got[0].1.contains("Please add a test"), "the review's text is in the details: {}", got[0].1);

            let comment = json!({"action": "created", "repository": {"full_name": "fleetlayer/fleetlayer"},
                "issue": {"number": 12, "title": "Fix the login form", "pull_request": {"url": "https://x"}},
                "comment": {"user": {"login": "carol"}, "body": "Looks good otherwise",
                    "html_url": "https://github.com/fleetlayer/fleetlayer/pull/12#issuecomment-1"}});
            gh(&app, &ep, "issue_comment", "p3", comment).await;
            let mut got = taken(&inbox).await;
            got.sort();
            assert_eq!(got.iter().map(|g| g.0.as_str()).collect::<Vec<_>>(), ["brancher", "reviewer"]);
            assert!(got[0].1.contains("Comment by carol on fleetlayer/fleetlayer#12 (fix-login)"), "{}", got[0].1);

            gh(&app, &ep, "pull_request", "p4", pr_event("closed", true)).await;
            let got = taken(&inbox).await;
            assert_eq!(got.len(), 2);
            assert!(got[0].1.contains("PR #12 merged"), "{}", got[0].1);
            let left = db::subscriptions(&app.db, "default").await.unwrap();
            assert_eq!(left.len(), 1, "the pull request's subscription ended with it, the branch's stays");
            assert_eq!(left[0].target, "brancher@laptop");
        }

        /// A session that owns a repository (`--subject owner/repo`) hears all of it: issues, discussions, pull
        /// requests on any branch, and every workflow run.
        #[tokio::test]
        async fn a_repository_subscription_hears_everything_in_it() {
            let (app, inbox, ep) = fleet().await;
            subscribe(&app, "default", &subscription("fleetlayer/fleetlayer", "owner@laptop"), None).await.unwrap();
            let issue = json!({"action": "opened", "repository": {"full_name": "fleetlayer/fleetlayer"},
                "sender": {"login": "dana"}, "issue": {"number": 7, "title": "Crash on start", "body": "It crashes",
                    "html_url": "https://github.com/fleetlayer/fleetlayer/issues/7"}});
            gh(&app, &ep, "issues", "i1", issue).await;
            gh(&app, &ep, "pull_request", "i2", pr_event("opened", false)).await;
            let disc = json!({"action": "created", "repository": {"full_name": "fleetlayer/fleetlayer"},
                "sender": {"login": "erin"}, "discussion": {"number": 9, "title": "Ideas", "body": "What about X?",
                    "html_url": "https://github.com/fleetlayer/fleetlayer/discussions/9"}});
            gh(&app, &ep, "discussion", "i3", disc).await;
            hook(&app, &ep, "i4", run("CI", 1, "completed", Some("success"))).await;
            let got = taken(&inbox).await;
            assert!(got.iter().all(|(t, _)| t == "owner"), "{got:?}");
            assert_eq!(got.len(), 4, "{got:?}");
            assert!(
                got[0].1.contains("Issue opened by dana on fleetlayer/fleetlayer#7 \"Crash on start\""),
                "{}",
                got[0].1
            );
            assert!(got[0].1.contains("It crashes"), "an opened issue's text is in the details");
            assert!(
                got[2].1.contains("Discussion created by erin on fleetlayer/fleetlayer#9 \"Ideas\""),
                "{}",
                got[2].1
            );
            assert!(got[3].1.contains("CI success"), "{}", got[3].1);
        }

        /// Hooking many repositories pings each: nobody hears a ping but the repository's or the channel's own
        /// subscribers, never the fallback or a commit's subscriber.
        #[tokio::test]
        async fn only_ci_results_go_to_the_fallback_and_pings_to_their_repository() {
            let (app, inbox, ep) = fleet().await;
            subscribe(&app, "default", &sub("pusher@laptop"), None).await.unwrap();
            let ping = |repo: &str| {
                json!({"zen": "Keep it simple.", "hook_id": 1, "hook": {"type": "Repository"},
                    "repository": {"full_name": repo}})
            };
            gh(&app, &ep, "ping", "g1", ping("fleetlayer/fleetlayer")).await;
            assert!(taken(&inbox).await.is_empty(), "not the fallback, not the commit's subscriber");
            // Nor another repository's pull requests, or GitHub Actions' check suites (they repeat its runs).
            let mut other_pr = pr_event("closed", true);
            other_pr["repository"]["full_name"] = json!("example-org/app");
            gh(&app, &ep, "pull_request", "g3", other_pr).await;
            let suite = json!({"action": "completed", "repository": {"full_name": "fleetlayer/fleetlayer"},
                "check_suite": {"head_branch": "main", "head_sha": SHA, "conclusion": "success",
                    "app": {"slug": "github-actions"}}});
            gh(&app, &ep, "check_suite", "g4", suite).await;
            assert!(taken(&inbox).await.is_empty(), "a commit's subscriber hears only its commit's runs");
            subscribe(&app, "default", &subscription("fleetlayer/fleetlayer", "owner@laptop"), None).await.unwrap();
            gh(&app, &ep, "ping", "g2", ping("fleetlayer/fleetlayer")).await;
            let got = taken(&inbox).await;
            assert_eq!(got.iter().map(|g| g.0.as_str()).collect::<Vec<_>>(), ["owner"]);
        }

        /// One merge to main heard by the repository's session (sc-9345): one message per workflow, never GitHub
        /// Actions' check suite repeating them; with --failures only the failed workflow, with --kind only its kinds.
        #[tokio::test]
        async fn one_merge_gives_one_message_per_workflow_and_filters_hold() {
            let (app, inbox, ep) = fleet().await;
            subscribe(&app, "default", &subscription("fleetlayer/fleetlayer", "owner@laptop"), None).await.unwrap();
            let failures = Subscription { failures: true, ..subscription("fleetlayer/fleetlayer", "fails@laptop") };
            subscribe(&app, "default", &failures, None).await.unwrap();
            let talk = Subscription {
                kinds: vec!["github.issues".into()],
                ..subscription("fleetlayer/fleetlayer", "talk@laptop")
            };
            subscribe(&app, "default", &talk, None).await.unwrap();
            gh(&app, &ep, "workflow_run", "m1", run("CI", 1, "completed", Some("success"))).await;
            gh(&app, &ep, "workflow_run", "m2", run("Site", 2, "completed", Some("failure"))).await;
            let suite = json!({"action": "completed", "repository": {"full_name": "fleetlayer/fleetlayer"},
                "check_suite": {"head_branch": "main", "head_sha": SHA, "conclusion": "failure",
                    "app": {"slug": "github-actions"}}});
            gh(&app, &ep, "check_suite", "m3", suite).await;
            let issue = json!({"action": "opened", "repository": {"full_name": "fleetlayer/fleetlayer"},
                "sender": {"login": "erin"}, "issue": {"number": 4, "title": "It crashes", "body": "When I…",
                    "html_url": "https://github.com/fleetlayer/fleetlayer/issues/4"}});
            gh(&app, &ep, "issues", "m4", issue).await;
            let got = taken(&inbox).await;
            let to = |t: &str| got.iter().filter(|g| g.0 == t).map(|g| g.1.clone()).collect::<Vec<_>>();
            let owner = to("owner");
            assert_eq!(owner.len(), 3, "two workflows and the issue, no check suite: {owner:?}");
            assert!(!owner.iter().any(|m| m.contains("check_suite")), "{owner:?}");
            let fails = to("fails");
            assert_eq!(fails.len(), 2, "the failed workflow and the issue: {fails:?}");
            assert!(fails[0].contains("Site failure"), "{}", fails[0]);
            let talk = to("talk");
            assert_eq!(talk.len(), 1, "{talk:?}");
            assert!(talk[0].contains("github.issues"), "{}", talk[0]);
        }

        /// The coordinator's quieter repository subscription (sc-9351): with --skip-bots a bot's comment and its edits
        /// don't come while a person's comment does; with --actions opened,closed a push to an open pull request
        /// (synchronize) and an edit don't, an opening does, and CI results still come whatever their action.
        /// Subscribing again replaces the filters.
        #[tokio::test]
        async fn actions_and_skip_bots_quiet_a_repository_subscription() {
            let (app, inbox, ep) = fleet().await;
            let repo = "fleetlayer/fleetlayer";
            let quiet = Subscription {
                actions: vec!["opened".into(), "closed".into(), "created".into()],
                skip_bots: true,
                skip_authors: vec!["Noisy-Person".into()],
                ..subscription(repo, "coord@laptop")
            };
            subscribe(&app, "default", &quiet, None).await.unwrap();
            subscribe(&app, "default", &subscription(repo, "all@laptop"), None).await.unwrap();
            let comment = |action: &str, login: &str, kind: &str| {
                json!({"action": action, "repository": {"full_name": repo},
                    "sender": {"login": login, "type": kind},
                    "issue": {"number": 12, "title": "Fix the login form", "pull_request": {"url": "https://x"}},
                    "comment": {"user": {"login": login, "type": kind}, "body": "Build 41: 3 snapshots changed",
                        "html_url": "https://github.com/fleetlayer/fleetlayer/pull/12#issuecomment-1"}})
            };
            gh(&app, &ep, "issue_comment", "b1", comment("created", "visual-bot[bot]", "Bot")).await;
            gh(&app, &ep, "issue_comment", "b2", comment("edited", "visual-bot[bot]", "Bot")).await;
            gh(&app, &ep, "issue_comment", "b3", comment("created", "a-ci-app", "Bot")).await;
            gh(&app, &ep, "issue_comment", "b4", comment("created", "noisy-person", "User")).await;
            gh(&app, &ep, "issue_comment", "h1", comment("created", "carol", "User")).await;
            gh(&app, &ep, "issue_comment", "h2", comment("edited", "carol", "User")).await;
            gh(&app, &ep, "pull_request", "s1", pr_event("synchronize", false)).await;
            gh(&app, &ep, "pull_request", "o1", pr_event("opened", false)).await;
            gh(&app, &ep, "workflow_run", "w1", run("CI", 1, "completed", Some("failure"))).await;
            let got = taken(&inbox).await;
            let to = |t: &str| got.iter().filter(|g| g.0 == t).map(|g| g.1.clone()).collect::<Vec<_>>();
            assert_eq!(to("all").len(), 8, "an unfiltered subscription hears all but the bot's edit: {:?}", to("all"));
            let coord = to("coord");
            assert_eq!(coord.len(), 3, "carol's comment, the opening and the failed run: {coord:?}");
            assert!(coord[0].contains("Comment by carol"), "{}", coord[0]);
            assert!(coord[1].contains("PR #12 opened"), "{}", coord[1]);
            assert!(coord[2].contains("CI failure"), "{}", coord[2]);

            // Subscribing again replaces the filters: edits come now, bots' too with --bot-edits.
            let all = Subscription { bot_edits: true, ..subscription(repo, "coord@laptop") };
            subscribe(&app, "default", &all, None).await.unwrap();
            let listed = db::subscriptions(&app.db, "default").await.unwrap();
            let coord = listed.iter().find(|s| s.target == "coord@laptop").unwrap();
            assert!(coord.actions.is_empty() && !coord.skip_bots && coord.skip_authors.is_empty(), "{coord:?}");
            assert!(coord.bot_edits, "kept");
            gh(&app, &ep, "issue_comment", "b5", comment("edited", "visual-bot[bot]", "Bot")).await;
            assert_eq!(taken(&inbox).await.iter().filter(|g| g.0 == "coord").count(), 1);
        }

        /// Leaving the merge queue reads as what happened (sc-10798): a drop is blocked, heard with --skip-bots too
        /// (sc-10910); the queue's merge (reason MERGE, still open) says merged, and --skip-bots hears the merge itself.
        #[tokio::test]
        async fn a_pull_request_leaving_the_merge_queue_reads_as_what_happened() {
            let (app, inbox, ep) = fleet().await;
            let repo = "fleetlayer/fleetlayer";
            let quiet = Subscription { skip_bots: true, ..subscription(repo, "coord@laptop") };
            subscribe(&app, "default", &quiet, None).await.unwrap();
            subscribe(&app, "default", &subscription(repo, "all@laptop"), None).await.unwrap();
            let queue = |reason: &str| {
                let mut e = pr_event("dequeued", false);
                e["sender"] = json!({"login": "github-merge-queue[bot]", "type": "Bot"});
                e["reason"] = json!(reason);
                e
            };
            gh(&app, &ep, "pull_request", "q1", queue("CI_FAILURE")).await;
            // The queue merging it: still open, merged false, only the reason says so (as GitHub sends it).
            gh(&app, &ep, "pull_request", "q2", queue("MERGE")).await;
            gh(&app, &ep, "pull_request", "q3", pr_event("closed", true)).await;
            let got = taken(&inbox).await;
            let to = |t: &str| got.iter().filter(|g| g.0 == t).map(|g| g.1.clone()).collect::<Vec<_>>();
            let coord = to("coord");
            assert_eq!(coord.len(), 2, "the drop and the merge, not the queue's own dequeue: {coord:?}");
            assert!(coord[0].contains("dropped from the merge queue (CI_FAILURE)"), "{}", coord[0]);
            assert!(coord[1].contains("PR #12 merged"), "{}", coord[1]);
            let all = to("all");
            assert_eq!(all.len(), 3, "{all:?}");
            assert!(all[1].contains("PR #12 left the merge queue, merged"), "{}", all[1]);
        }

        /// A bot keeping its status comment current doesn't wake a pull request's subscribers (sc-11698): its edits
        /// reach only a subscription with --bot-edits, while its new comment, and a person editing its comment, reach
        /// every one.
        #[tokio::test]
        async fn a_bots_comment_edit_wakes_only_who_asked_for_bot_edits() {
            let (app, inbox, ep) = fleet().await;
            let repo = "fleetlayer/fleetlayer";
            subscribe(&app, "default", &subscription(repo, "plain@laptop"), None).await.unwrap();
            let opted = Subscription { bot_edits: true, ..subscription(repo, "opted@laptop") };
            subscribe(&app, "default", &opted, None).await.unwrap();
            let comment = |action: &str, by: (&str, &str), author: &str| {
                json!({"action": action, "repository": {"full_name": repo},
                    "sender": {"login": by.0, "type": by.1},
                    "issue": {"number": 12, "title": "Fix the login form", "pull_request": {"url": "https://x"}},
                    "comment": {"user": {"login": author, "type": "Bot"}, "body": "Build 41: 3 snapshots changed",
                        "html_url": "https://github.com/fleetlayer/fleetlayer/pull/12#issuecomment-1"}})
            };
            let bot = ("visualci-com[bot]", "Bot");
            gh(&app, &ep, "issue_comment", "e1", comment("edited", bot, bot.0)).await;
            gh(&app, &ep, "pull_request_review_comment", "e2", comment("edited", bot, bot.0)).await;
            gh(&app, &ep, "issue_comment", "c1", comment("created", bot, bot.0)).await;
            gh(&app, &ep, "issue_comment", "p1", comment("edited", ("carol", "User"), bot.0)).await;
            let got = taken(&inbox).await;
            let to = |t: &str| got.iter().filter(|g| g.0 == t).count();
            assert_eq!(to("plain"), 2, "the bot's new comment and carol's edit: {got:?}");
            assert_eq!(to("opted"), 4, "{got:?}");
            // Still stored on the channel.
            let stored = db::recent_events(&app.db, "default", 10).await.unwrap();
            assert_eq!(stored.len(), 4, "{stored:?}");
        }

        /// A `--branch --failures` subscription on a pull request's branch hears nothing of a bot keeping its comment
        /// current, however often it edits it (sc-10948: five identical VisualCI edits woke the coordinator for PR #76),
        /// and still hears a failed run.
        #[tokio::test]
        async fn a_failures_branch_subscription_hears_no_bot_comment_edits() {
            let (app, inbox, ep) = fleet().await;
            let failures =
                Subscription { failures: true, ..subscription("fleetlayer/fleetlayer@fix-login", "brancher@laptop") };
            subscribe(&app, "default", &failures, None).await.unwrap();
            // The pull request's own event records its branch, so its comments find their way to fix-login.
            gh(&app, &ep, "pull_request", "o1", pr_event("opened", false)).await;
            taken(&inbox).await;
            let edit = json!({"action": "edited", "repository": {"full_name": "fleetlayer/fleetlayer"},
                "sender": {"login": "visualci-com[bot]", "type": "Bot"},
                "issue": {"number": 12, "title": "Fix the login form", "pull_request": {"url": "https://x"}},
                "comment": {"user": {"login": "visualci-com[bot]", "type": "Bot"}, "body": "Build 41: waiting",
                    "html_url": "https://github.com/fleetlayer/fleetlayer/pull/12#issuecomment-1"}});
            for n in 0..5 {
                gh(&app, &ep, "issue_comment", &format!("e{n}"), edit.clone()).await;
            }
            assert!(taken(&inbox).await.is_empty(), "no bot edit wakes it");
            let mut failed = run("CI", 7, "completed", Some("failure"));
            failed["workflow_run"]["head_branch"] = json!("fix-login");
            gh(&app, &ep, "workflow_run", "f1", failed).await;
            assert_eq!(taken(&inbox).await.len(), 1, "a failure still does");
        }

        /// A green run on a pull request's branch that only a watch hears reaches the watcher, never the channel's
        /// fallback: the fallback takes GitHub's CI only when it failed on a default branch, however the event came to
        /// be published (4 Dec 2026, a coordinator was sent another repository's green run). A failure on main still
        /// reaches it.
        #[tokio::test]
        async fn a_watched_green_run_on_a_branch_skips_the_fallback() {
            let (app, inbox, ep) = fleet().await;
            let w = fleetlayer_protocol::link::WatchRequest {
                channel: "ci".into(),
                subject: Some("fleetlayer/fleetlayer@work/branch".into()),
                kinds: vec![],
                target: "watcher@laptop".into(),
                note: None,
                for_secs: None,
                address: None,
            };
            crate::watches::add(&app, "default", &w).await.unwrap();
            let mut green = run("CI", 1, "completed", Some("success"));
            green["workflow_run"]["head_branch"] = json!("work/branch");
            green["workflow_run"]["event"] = json!("pull_request");
            hook(&app, &ep, "g1", green).await;
            let got = taken(&inbox).await;
            assert_eq!(got.iter().map(|g| g.0.as_str()).collect::<Vec<_>>(), ["watcher"], "{got:?}");
            hook(&app, &ep, "f1", run("CI", 2, "completed", Some("failure"))).await;
            let got = taken(&inbox).await;
            assert_eq!(got.iter().map(|g| g.0.as_str()).collect::<Vec<_>>(), ["fallback"], "{got:?}");
        }

        #[tokio::test]
        async fn a_release_says_its_tag() {
            let (app, inbox, ep) = fleet().await;
            subscribe(&app, "default", &subscription("fleetlayer/fleetlayer", "owner@laptop"), None).await.unwrap();
            let rel = json!({"action": "published", "repository": {"full_name": "fleetlayer/fleetlayer"},
                "release": {"tag_name": "v0.4.0", "name": "v0.4.0", "html_url": "https://github.com/fleetlayer/fleetlayer/releases/tag/v0.4.0"}});
            gh(&app, &ep, "release", "r1", rel).await;
            let got = taken(&inbox).await;
            assert_eq!(got[0].0, "owner");
            assert!(got[0].1.contains("Release v0.4.0 published on fleetlayer/fleetlayer https://"), "{}", got[0].1);
        }

        /// Commit subscriptions that end with nothing delivered for their repository, twice in a row on different
        /// commits, make a health problem; the repository's next delivery clears it.
        #[tokio::test]
        async fn pushes_nobody_heard_about_make_a_problem() {
            let (app, inbox, ep) = fleet().await;
            let other = "ffffffffffffffffffffffffffffffffffffffff";
            let late = || db::now_ms() + COMMIT_WITHIN_MAX_SECS as i64 * 1000;
            // The repository's CI results have come here before (another commit's run).
            let mut before = run("CI", 9, "completed", Some("success"));
            before["workflow_run"]["head_sha"] = json!("e".repeat(40));
            hook(&app, &ep, "d0", before).await;
            taken(&inbox).await;
            subscribe(&app, "default", &sub("pusher@laptop"), None).await.unwrap();
            subscribe(&app, "default", &sub("other@laptop"), None).await.unwrap();
            assert_eq!(expire_commit_subscriptions(&app, late()).await.unwrap(), 2);
            assert!(delivery_problems(&app.db).await.is_empty(), "one commit, however many waited, is one miss");
            subscribe(&app, "default", &subscription(&format!("fleetlayer/fleetlayer@{other}"), "pusher@laptop"), None)
                .await
                .unwrap();
            expire_commit_subscriptions(&app, late()).await.unwrap();
            let p = delivery_problems(&app.db).await;
            assert_eq!(p.len(), 1, "{p:?}");
            assert!(
                p[0].contains("nothing delivered for fleetlayer/fleetlayer while agents waited on 2 commits"),
                "{}",
                p[0]
            );
            taken(&inbox).await;
            hook(&app, &ep, "d1", run("CI", 1, "requested", None)).await;
            assert!(delivery_problems(&app.db).await.is_empty(), "a delivery clears it");
        }

        /// A repository whose CI isn't reported here (CircleCI, with only GitHub's check suites and pull requests
        /// coming) never makes a "nothing delivered" problem, however many commits sessions wait on; and any delivery
        /// from a repository clears one it had (4 Dec 2026: a CircleCI repository failed /healthz and rolled back a
        /// deploy).
        #[tokio::test]
        async fn a_repository_without_workflow_runs_isnt_starved() {
            let (app, _inbox, ep) = fleet().await;
            let late = || db::now_ms() + COMMIT_WITHIN_MAX_SECS as i64 * 1000;
            let repo = "acme/circle";
            for (i, sha) in ["a".repeat(40), "b".repeat(40), "c".repeat(40)].iter().enumerate() {
                let suite = json!({"action": "completed", "repository": {"full_name": repo},
                    "check_suite": {"head_branch": "main", "head_sha": sha, "conclusion": "success",
                        "app": {"slug": "circleci-checks"}}});
                gh(&app, &ep, "check_suite", &format!("c{i}"), suite).await;
                let pr = json!({"action": "opened", "repository": {"full_name": repo}, "sender": {"login": "a"},
                    "pull_request": {"number": i, "title": "x", "head": {"ref": "x", "sha": sha}}});
                gh(&app, &ep, "pull_request", &format!("p{i}"), pr).await;
                subscribe(&app, "default", &subscription(&format!("{repo}@{sha}"), "pusher@laptop"), None)
                    .await
                    .unwrap();
                expire_commit_subscriptions(&app, late()).await.unwrap();
            }
            assert!(delivery_problems(&app.db).await.is_empty(), "{:?}", delivery_problems(&app.db).await);
            // Misses recorded for it before this rule stop counting at once.
            for sha in ["d".repeat(40), "e".repeat(40)] {
                db::note_delivery_miss(&app.db, "default", "ci", repo, &sha).await.unwrap();
            }
            assert!(delivery_problems(&app.db).await.is_empty(), "{:?}", delivery_problems(&app.db).await);

            // A repository that does get workflow runs and then stops: a problem, which its next pull request clears.
            let other = "ffffffffffffffffffffffffffffffffffffffff";
            hook(&app, &ep, "w1", run("CI", 1, "completed", Some("success"))).await;
            for sha in ["1".repeat(40), other.to_string()] {
                subscribe(&app, "default", &subscription(&format!("fleetlayer/fleetlayer@{sha}"), "p@laptop"), None)
                    .await
                    .unwrap();
                expire_commit_subscriptions(&app, late()).await.unwrap();
            }
            assert_eq!(delivery_problems(&app.db).await.len(), 1);
            gh(&app, &ep, "pull_request", "p9", pr_event("opened", false)).await;
            assert!(delivery_problems(&app.db).await.is_empty(), "any delivery clears it");
        }

        #[tokio::test]
        async fn a_short_sha_subscription_is_refused() {
            let (app, _inbox, _ep) = fleet().await;
            let e = subscribe(&app, "default", &subscription("fleetlayer/fleetlayer@908ba2725", "a@laptop"), None)
                .await
                .unwrap_err();
            assert!(e.message.contains("--commit"), "{}", e.message);
            subscribe(&app, "default", &subscription("fleetlayer/fleetlayer@fix-login", "a@laptop"), None)
                .await
                .unwrap();
        }
    }

    fn endpoint(config: crate::endpoint_config::EndpointConfig, all_actions: bool) -> db::Endpoint {
        db::Endpoint {
            id: "ep1".into(),
            label: "circleci".into(),
            channel: "ci".into(),
            created_at: 0,
            event_count: 0,
            last_event_at: None,
            signing_secret: None,
            signed: false,
            all_actions,
            config,
            ..Default::default()
        }
    }

    #[test]
    fn reading_a_delivery_picks_its_reader_then_filters_and_fills_templates() {
        let fixture =
            |n: &str| std::fs::read(format!("{}/src/fixtures/webhooks/{n}", env!("CARGO_MANIFEST_DIR"))).unwrap();
        let q = HashMap::new();
        let h = HeaderMap::new();
        let failed = fixture("circleci-workflow-completed.json");
        let mut passed: Value = serde_json::from_slice(&failed).unwrap();
        passed["workflow"]["status"] = json!("success");
        let passed = passed.to_string().into_bytes();

        // By default a CircleCI endpoint passes on every workflow's result but only failed jobs, unless it delivers
        // every action.
        let plain = endpoint(Default::default(), false);
        assert_eq!(read(&plain, &h, &q, &failed)[0].kind, "circleci.workflow-completed");
        assert_eq!(read(&plain, &h, &q, &passed).len(), 1, "the agent that pushed waits for a success too");
        let job = fixture("circleci-job-completed-app.json");
        let jh = {
            let mut jh = HeaderMap::new();
            jh.insert("circleci-event-type", "job-completed".parse().unwrap());
            jh
        };
        assert!(read(&plain, &jh, &q, &job).is_empty(), "a job's success isn't passed on");
        assert_eq!(read(&endpoint(Default::default(), true), &jh, &q, &job).len(), 1);

        // Its own filters replace that default; its templates replace the reader's subject, summary and repeat key.
        let config = crate::endpoint_config::ConfigChange {
            filters: Some(vec!["pipeline.vcs.branch=main".into(), "workflow.status!=canceled".into()]),
            summary: Some("{workflow.name} {workflow.status} (#{pipeline.number})".into()),
            repeat_key: Some("{workflow.id}".into()),
            ..Default::default()
        }
        .apply_to(&Default::default())
        .unwrap();
        let ep = endpoint(config, false);
        let e = read(&ep, &h, &q, &passed);
        assert_eq!(e.len(), 1, "a success passes the endpoint's own filters");
        assert_eq!(e[0].summary, "nightly success (#130)");
        assert_eq!(e[0].subject.as_deref(), Some("example-org/app@main"), "the reader's subject stays");
        assert_eq!(e[0].dedupe_key.as_deref(), Some("ep1:fda08377-fe7e-46b1-8992-3a7aaecac9c3"));
        let mut other: Value = serde_json::from_slice(&failed).unwrap();
        other["pipeline"]["vcs"]["branch"] = json!("feature");
        assert!(read(&ep, &h, &q, other.to_string().as_bytes()).is_empty());

        // A pinned reader wins over detection: generic reads a GitHub-looking delivery as plain JSON.
        let generic = crate::endpoint_config::ConfigChange { reader: Some("generic".into()), ..Default::default() }
            .apply_to(&Default::default())
            .unwrap();
        let mut gh = HeaderMap::new();
        gh.insert("x-github-event", "push".parse().unwrap());
        let e = read(&endpoint(generic, false), &gh, &q, br#"{"message":"hello"}"#);
        assert_eq!((e[0].kind.as_str(), e[0].summary.as_str()), ("webhook", "hello"));

        // Sentry's repeat key is the endpoint's: two Sentry endpoints on one channel don't take each other's issues.
        let mut sh = HeaderMap::new();
        sh.insert("sentry-hook-resource", "event_alert".parse().unwrap());
        let e = read(&endpoint(Default::default(), false), &sh, &q, &fixture("sentry-event-alert.json"));
        assert!(e[0].dedupe_key.as_deref().unwrap().starts_with("ep1:sentry:1117540176:"), "{:?}", e[0].dedupe_key);
    }

    #[test]
    fn parse_slots_are_per_node() {
        // A node that hangs holds four slots of its own; another node's endpoints keep theirs.
        let l = Limits::default();
        let hung = l.parsing("default", "hung");
        let _held: Vec<_> = (0..PARSERS_AT_ONCE).map(|_| hung.try_acquire().unwrap()).collect();
        assert!(l.parsing("default", "hung").try_acquire().is_err());
        assert!(l.parsing("default", "other").try_acquire().is_ok());
        assert!(l.parsing("another-tenant", "hung").try_acquire().is_ok(), "node names are per tenant");
    }

    #[test]
    fn a_commit_status_and_a_pull_request_keep_what_a_queue_needs() {
        let status = json!({"sha": "1a2b3c", "context": "ci/example: deploy_staging", "state": "failure",
            "target_url": "https://ci.example.com/job/9", "repository": {"full_name": "org/app"},
            "commit": {"commit": {"message": "a long message nobody needs"}}});
        let b = github_body("status", &status);
        assert_eq!(b["sha"], "1a2b3c");
        assert_eq!(b["context"], "ci/example: deploy_staging");
        assert_eq!(b["state"], "failure");
        assert_eq!(b["url"], "https://ci.example.com/job/9");
        assert!(b.get("commit").is_none(), "the body stays small: {b}");
        let pr = json!({"action": "closed", "repository": {"full_name": "org/app"},
            "pull_request": {"number": 1093, "merged": true, "head": {"ref": "feature", "sha": "9f8e"},
                "html_url": "https://github.com/org/app/pull/1093"}});
        let b = github_body("pull_request", &pr);
        assert_eq!((b["number"].as_i64(), b["merged"].as_bool()), (Some(1093), Some(true)));
        assert_eq!((b["branch"].as_str(), b["sha"].as_str()), (Some("feature"), Some("9f8e")));
        // Another event's fields aren't read as a status's
        let push =
            github_body("push", &json!({"state": "x", "sha": "nope", "target_url": "https://x", "after": "abc"}));
        assert!(push.get("state").is_none() && push.get("url").is_none(), "{push}");
        assert_eq!(push["sha"], "abc");
        // Only web links
        let odd = github_body("status", &json!({"sha": "1", "state": "success", "target_url": "javascript:alert(1)"}));
        assert!(odd.get("url").is_none(), "{odd}");
    }
}

#[cfg(test)]
#[path = "commit_summary_tests.rs"]
mod commit_summary_tests;

#[cfg(test)]
#[path = "hooks_circleci_tests.rs"]
mod circleci_tests;

#[cfg(test)]
#[path = "hooks_limit_tests.rs"]
mod limit_tests;

#[cfg(test)]
#[path = "hooks_busy_tests.rs"]
mod busy_tests;
