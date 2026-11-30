//! Subscriptions that start their session (`fleetlayer subscribe … --start`): when an event can't be delivered because
//! the subscribed session isn't running, and its node is linked, the control plane starts it, as a start by the node's
//! own shell (`-@<node>`: only a session's own node can subscribe it), through the ordinary start path: limits, the
//! policy's `start`, approvals, the audit log, then the node. It resumes the tab's newest session (only one that worked
//! in the subscription's folder, when it names one), or starts a fresh one in that folder, with the event as its first
//! prompt. At most once in ten minutes per subscription; events in between are kept, and the session reads them with
//! `fleetlayer events`. The start runs in the background, so whoever published the event never waits for it.

use std::sync::Arc;

use fleetlayer_protocol::ext::Event;
use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::RpcError;

use crate::App;
use crate::db::{self, StartWith, Subscription};

/// The least time between two starts by one subscription.
pub const EVERY_MS: i64 = 10 * 60 * 1000;

/// A start to make, queued by the delivery that missed.
pub struct Job {
    tenant: String,
    sub_id: i64,
    with: StartWith,
    channel: String,
    subject: Option<String>,
    tab: String,
    node: String,
    event: String,
}

/// The queue of starts, read by [`run`]. Its receiver is taken once, by the task `serve` starts.
pub struct Queue {
    tx: tokio::sync::mpsc::UnboundedSender<Job>,
    rx: std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<Job>>>,
}

impl Default for Queue {
    fn default() -> Self {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        Queue { tx, rx: std::sync::Mutex::new(Some(rx)) }
    }
}

/// Make the queued starts, one after another, for as long as the control plane runs.
pub async fn run(app: Arc<App>) {
    let Some(mut rx) = app.links.starts.rx.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
    while let Some(job) = rx.recv().await {
        let outcome = start(&app, &job).await;
        let error = outcome.as_ref().err().map(|e| e.message.clone());
        match &outcome {
            Ok(s) => tracing::info!(session = %s.address, channel = %job.channel, "a subscription started its session"),
            Err(e) => tracing::warn!(
                session = %format!("{}@{}", job.tab, job.node), channel = %job.channel,
                "a subscription couldn't start its session: {}", e.message
            ),
        }
        if let Err(e) = db::start_ended(&app.db, job.sub_id, error.as_deref()).await {
            tracing::warn!("recording a subscription's start: {e}");
        }
    }
}

/// Check how a subscription starts its session: a session (`<tab>@<node>`, not a plugin), an absolute folder, a
/// harness the node knows.
pub fn check(s: &Subscription) -> Result<(), RpcError> {
    let Some(w) = &s.start else { return Ok(()) };
    let Some((tab, _)) = crate::route::split_target(&s.target) else {
        return Err(RpcError::invalid_params(format!("{} isn't <tab>@<node>", s.target)));
    };
    if tab.contains(':') || tab == "-" {
        return Err(RpcError::invalid_params(
            "only a session's subscription can start it, not a plugin's or a shell's",
        ));
    }
    if let Some(cwd) = &w.cwd
        && (!cwd.starts_with('/') || cwd.chars().any(char::is_control))
    {
        return Err(RpcError::invalid_params(format!("--cwd {cwd:?} isn't an absolute folder")));
    }
    if let Some(h) = &w.harness
        && !matches!(h.as_str(), "claude" | "codex")
    {
        return Err(RpcError::invalid_params(format!("--harness {h:?} isn't claude or codex")));
    }
    Ok(())
}

/// After event `e` (on `subjects`) couldn't be delivered to `target`: when the target isn't running, its node is
/// linked, and one of its subscriptions the event matches starts it, queue a start (once in ten minutes). Answers what
/// to add to the delivery's result: that it's starting, or nothing.
pub async fn after_missed(
    app: &App,
    tenant: &str,
    e: &Event,
    source: &str,
    subjects: &[&str],
    target: &str,
) -> Option<String> {
    let (tab, node) = crate::route::split_target(target)?;
    if tab.contains(':') || tab == "-" {
        return None;
    }
    let subs = db::start_subscriptions(&app.db, tenant, &e.channel, subjects, target).await.ok()?;
    let (sub_id, with) = subs.into_iter().next()?;
    // Only a session that isn't running: a busy one, or one waiting on its person, keeps the event as missed.
    if app.links.peer(tenant, node).await.is_none() || running(app, tenant, node, tab).await {
        return None;
    }
    if !db::claim_start(&app.db, sub_id, EVERY_MS).await.unwrap_or(false) {
        return Some("it isn't running, and its subscription started it less than ten minutes ago".into());
    }
    let subject = subs_subject(app, tenant, sub_id).await;
    let job = Job {
        tenant: tenant.into(),
        sub_id,
        with,
        channel: e.channel.clone(),
        subject,
        tab: tab.into(),
        node: node.into(),
        event: crate::route::render_event(e, source),
    };
    if app.links.starts.tx.send(job).is_err() {
        return Some("it isn't running, and the control plane couldn't start it".into());
    }
    Some("it isn't running: its subscription is starting it, and the event is its first prompt".into())
}

/// The subject subscription `id` is for, for the first prompt.
async fn subs_subject(app: &App, tenant: &str, id: i64) -> Option<String> {
    sqlx::query_scalar::<_, Option<String>>("SELECT subject FROM subscriptions WHERE tenant = ? AND id = ?")
        .bind(tenant)
        .bind(id)
        .fetch_optional(&app.db)
        .await
        .ok()
        .flatten()
        .flatten()
}

/// Whether a session with tab `tab` runs on `node`, as the node last reported.
async fn running(app: &App, tenant: &str, node: &str, tab: &str) -> bool {
    db::node_sessions(&app.db, tenant, node).await.unwrap_or_default().iter().any(|s| {
        s["meta"]["tab"].as_str() == Some(tab) && s["ended"].is_null() && s["meta"]["running"].as_bool().unwrap_or(true)
    })
}

/// What the started session reads first.
pub fn first_prompt(channel: &str, subject: Option<&str>, target: &str, event: &str) -> String {
    let what = match subject {
        Some(s) => format!("{channel} (subject {s})"),
        None => channel.to_string(),
    };
    let unsubscribe = match subject {
        Some(s) => format!("fleetlayer unsubscribe {channel} --subject {s}"),
        None => format!("fleetlayer unsubscribe {channel}"),
    };
    format!(
        "Fleetlayer started this session because an event arrived for its subscription to {what} while it wasn't \
         running ({target}). Run `fleetlayer events` for any others that came in meanwhile, and `{unsubscribe}` if \
         you no longer want them to start it.\n\n{event}"
    )
}

/// Make one start: resume the tab's newest session (in the subscription's folder, when it names one), else start a
/// fresh one there.
async fn start(app: &App, j: &Job) -> Result<l::SessionStarted, RpcError> {
    let target = format!("{}@{}", j.tab, j.node);
    let prompt = first_prompt(&j.channel, j.subject.as_deref(), &target, &j.event);
    let why = format!("an event for its subscription to {}", j.channel);
    let call = |spec: l::StartSpec| l::SessionStart {
        node: j.node.clone(),
        spec,
        caller: "-".into(),
        justification: Some(why.clone()),
    };
    let named = db::sessions_named_in(&app.db, &j.tenant, &j.node, &j.tab).await.map_err(RpcError::internal)?;
    let resumable = named.into_iter().find(|(_, cwd)| match &j.with.cwd {
        // Tab names get reused for unrelated work: with a folder, only a session that worked there.
        Some(want) => cwd.as_deref() == Some(want.as_str()),
        None => true,
    });
    if let Some((id, _)) = resumable {
        let spec = l::StartSpec {
            resume: Some(id.clone()),
            tab: Some(j.tab.clone()),
            prompt: Some(prompt.clone()),
            notify: Some(l::Notify::Off),
            ..Default::default()
        };
        match crate::route::start_session_via(app, &j.tenant, &j.node, call(spec), "subscription").await {
            Ok(s) => return Ok(s),
            // A session its harness can't resume any more starts fresh, when the subscription says where.
            Err(e) if resume_gone(&e) && j.with.cwd.is_some() => {
                tracing::info!(session = %id, "couldn't resume it ({}): starting fresh", e.message);
            }
            Err(e) => return Err(e),
        }
    }
    let Some(cwd) = &j.with.cwd else {
        return Err(RpcError::refused(format!(
            "{target} has no session to resume, and its subscription names no folder to start one in: subscribe again \
             with --start --cwd <folder>"
        )));
    };
    let spec = l::StartSpec {
        tab: Some(j.tab.clone()),
        cwd: Some(cwd.clone()),
        harness: j.with.harness.clone(),
        prompt: Some(prompt),
        notify: Some(l::Notify::Off),
        ..Default::default()
    };
    crate::route::start_session_via(app, &j.tenant, &j.node, call(spec), "subscription").await
}

/// Whether a resume failed because the session can't be resumed (gone, unknown), not for a reason a fresh start shares.
fn resume_gone(e: &RpcError) -> bool {
    use fleetlayer_protocol::rpc::code;
    matches!(e.code, code::NO_SUCH | code::UNKNOWN_SESSION)
}

/// Subscriptions whose last start failed within the hour, for `/healthz`.
pub async fn problems(db: &db::Db) -> Vec<String> {
    let since = db::now_ms() - 3600 * 1000;
    let Ok(failed) = db::failed_starts(db, since).await else { return vec![] };
    failed
        .into_iter()
        .map(|(_, s)| {
            let on = match &s.subject {
                Some(subj) => format!("{} (subject {subj})", s.channel),
                None => s.channel.clone(),
            };
            let err = s.start.and_then(|w| w.last_start_error).unwrap_or_default();
            format!("{}'s subscription to {on} couldn't start its session within the last hour: {err}", s.target)
        })
        .collect()
}

/// The note `fleetlayer session close` gives when the closed session has subscriptions that start it again.
pub async fn close_note(app: &App, tenant: &str, target: &str) -> Option<String> {
    let subs = db::starting(&app.db, tenant, target).await.ok()?;
    if subs.is_empty() {
        return None;
    }
    let undo: Vec<String> = subs
        .iter()
        .map(|s| match &s.subject {
            Some(subj) => format!("fleetlayer unsubscribe {} --subject {subj} --target {target}", s.channel),
            None => format!("fleetlayer unsubscribe {} --target {target}", s.channel),
        })
        .collect();
    Some(format!(
        "{target} has {} that start{} it again when an event comes: {} to stop that",
        if subs.len() == 1 { "a subscription" } else { "subscriptions" },
        if subs.len() == 1 { "s" } else { "" },
        undo.join("; ")
    ))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use async_trait::async_trait;
    use fleetlayer_plugin::{Handler, Peer};
    use serde_json::{Value, json};
    use tokio::sync::{Mutex as AsyncMutex, mpsc};

    use super::*;
    use crate::link::NodeConn;

    /// A node whose sessions aren't running (every delivery is refused as "no session called …"), keeping each start
    /// it's asked for, and refusing a resume of an ID in `gone`.
    #[derive(Default)]
    struct Node {
        starts: AsyncMutex<Vec<Value>>,
        gone: AsyncMutex<Vec<String>>,
    }

    #[async_trait]
    impl Handler for Node {
        async fn request(&self, _peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
            if method == l::method::SESSION_SERVE {
                if let Some(id) = p["resume"].as_str()
                    && self.gone.lock().await.iter().any(|g| g == id)
                {
                    return Err(RpcError::no_such(&format!("no session {id} to resume"), vec![]));
                }
                self.starts.lock().await.push(p.clone());
                let tab = p["tab"].as_str().unwrap_or("x").to_string();
                return Ok(json!({"node": "infra", "tab": tab, "address": format!("{tab}@infra"),
                    "sessionId": "new-session", "promptError": null}));
            }
            Err(RpcError::no_such("no session called sentry-errors", vec![]))
        }
    }

    struct Nothing;
    #[async_trait]
    impl Handler for Nothing {
        async fn request(&self, _peer: &Peer, method: &str, _p: Value) -> Result<Value, RpcError> {
            Err(RpcError::method_not_found(method))
        }
    }

    async fn fleet(policy: &str) -> (Arc<App>, Arc<Node>) {
        let app = Arc::new(App {
            db: db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: None,
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        });
        db::enrol(&app.db, "default", "infra").await.unwrap();
        crate::people::agent_admit(&app.db, "default", "*@infra", "admin").await.unwrap();
        crate::authz::store(&app.db, "default", policy).await.unwrap();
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
        tokio::spawn(run(app.clone()));
        (app, node)
    }

    const AUTONOMOUS: &str = "version: 2\ndefault: allow\nask: []\n";

    fn subscription(cwd: Option<&str>) -> Subscription {
        Subscription {
            channel: "errors".into(),
            subject: Some("talira".into()),
            target: "sentry-errors@infra".into(),
            start: Some(StartWith { cwd: cwd.map(str::to_string), ..Default::default() }),
        }
    }

    fn event(n: u32) -> Event {
        Event {
            channel: "errors".into(),
            kind: "sentry.alert".into(),
            subject: Some("talira".into()),
            at: jiff::Timestamp::now(),
            dedupe_key: Some(format!("e{n}")),
            summary: format!("Sentry error in talira: KeyError {n}"),
            body: Value::Null,
        }
    }

    async fn publish(app: &App, n: u32) -> String {
        let r = crate::route::publish(app, "default", event(n), "sentry webhook").await.unwrap();
        r.deliveries[0].error.clone().unwrap_or_default()
    }

    async fn starts(node: &Node, want: usize) -> Vec<Value> {
        for _ in 0..100 {
            if node.starts.lock().await.len() >= want {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        std::mem::take(&mut *node.starts.lock().await)
    }

    async fn record(app: &App) -> StartWith {
        db::subscriptions(&app.db, "default").await.unwrap().remove(0).start.unwrap()
    }

    #[tokio::test]
    async fn an_event_for_a_session_that_isnt_running_starts_it_once_in_ten_minutes() {
        let (app, node) = fleet(AUTONOMOUS).await;
        db::subscribe(&app.db, "default", &subscription(Some("/srv/talira"))).await.unwrap();
        let note = publish(&app, 1).await;
        assert!(note.contains("its subscription is starting it"), "{note}");
        let got = starts(&node, 1).await;
        assert_eq!(got.len(), 1);
        let s = &got[0];
        assert_eq!((s["tab"].as_str(), s["cwd"].as_str()), (Some("sentry-errors"), Some("/srv/talira")));
        assert!(s["resume"].is_null(), "no session to resume: a fresh one");
        assert_eq!(s["caller"], "-@infra", "a start by the node's own shell");
        assert_eq!(s["notify"], "off");
        let prompt = s["prompt"].as_str().unwrap();
        assert!(prompt.starts_with("Fleetlayer started this session because an event arrived for its subscription to errors (subject talira)"), "{prompt}");
        assert!(
            prompt.contains("fleetlayer unsubscribe errors --subject talira") && prompt.contains("fleetlayer events")
        );
        assert!(prompt.contains("Sentry error in talira: KeyError 1") && prompt.contains("outside data"), "{prompt}");
        let w = record(&app).await;
        assert_eq!((w.starts, w.last_start_error), (1, None));
        // Within ten minutes the next event stays missed: no second start.
        let note = publish(&app, 2).await;
        assert!(note.contains("started it less than ten minutes ago"), "{note}");
        assert!(starts(&node, 1).await.is_empty());
        // The parent is the node's shell, by way of the subscription, told nothing.
        let (parent, via, notify): (String, String, String) =
            sqlx::query_as("SELECT parent, via, notify FROM session_parents").fetch_one(&app.db).await.unwrap();
        assert_eq!((parent.as_str(), via.as_str(), notify.as_str()), ("-@infra", "subscription", "off"));
    }

    #[tokio::test]
    async fn it_resumes_only_a_session_that_worked_in_its_folder() {
        let (app, node) = fleet(AUTONOMOUS).await;
        let session = |id: &str, cwd: &str| json!({"sessionId": id, "cwd": cwd, "meta": {"tab": "sentry-errors"}});
        db::upsert_session(&app.db, "default", "infra", &session("old-right", "/srv/talira")).await.unwrap();
        db::remove_session(&app.db, "default", "infra", "old-right").await.unwrap();
        tokio::time::sleep(Duration::from_millis(5)).await;
        // A newer session under the same tab, for something else.
        db::upsert_session(&app.db, "default", "infra", &session("new-other", "/home/me/other")).await.unwrap();
        db::remove_session(&app.db, "default", "infra", "new-other").await.unwrap();
        db::subscribe(&app.db, "default", &subscription(Some("/srv/talira"))).await.unwrap();
        publish(&app, 1).await;
        let got = starts(&node, 1).await;
        assert_eq!(got[0]["resume"], "old-right", "{got:?}");
        assert_eq!(got[0]["tab"], "sentry-errors");

        // One its harness can't resume any more: a fresh start in the folder.
        let (app, node) = fleet(AUTONOMOUS).await;
        db::upsert_session(&app.db, "default", "infra", &session("lost", "/srv/talira")).await.unwrap();
        db::remove_session(&app.db, "default", "infra", "lost").await.unwrap();
        node.gone.lock().await.push("lost".into());
        db::subscribe(&app.db, "default", &subscription(Some("/srv/talira"))).await.unwrap();
        publish(&app, 1).await;
        let got = starts(&node, 1).await;
        assert!(got[0]["resume"].is_null() && got[0]["cwd"] == "/srv/talira", "{got:?}");

        // Without a folder: the tab's newest, wherever it worked.
        let (app, node) = fleet(AUTONOMOUS).await;
        db::upsert_session(&app.db, "default", "infra", &session("anywhere", "/x")).await.unwrap();
        db::remove_session(&app.db, "default", "infra", "anywhere").await.unwrap();
        db::subscribe(&app.db, "default", &subscription(None)).await.unwrap();
        publish(&app, 1).await;
        assert_eq!(starts(&node, 1).await[0]["resume"], "anywhere");
    }

    #[tokio::test]
    async fn a_running_session_or_an_offline_node_is_never_started() {
        let (app, node) = fleet(AUTONOMOUS).await;
        let running = json!({"sessionId": "s1", "cwd": "/srv", "meta": {"tab": "sentry-errors", "running": true}});
        db::upsert_session(&app.db, "default", "infra", &running).await.unwrap();
        db::subscribe(&app.db, "default", &subscription(Some("/srv"))).await.unwrap();
        let note = publish(&app, 1).await;
        assert!(!note.contains("starting"), "busy or blocked, not stopped: {note}");
        assert!(starts(&node, 1).await.is_empty());
        db::remove_session(&app.db, "default", "infra", "s1").await.unwrap();
        app.links.nodes.lock().await.clear();
        publish(&app, 2).await;
        assert!(starts(&node, 1).await.is_empty(), "its node is offline");
        assert_eq!(record(&app).await.starts, 0);
    }

    #[tokio::test]
    async fn a_start_that_fails_is_recorded_and_shows_in_health() {
        // Nothing to resume and no folder to start in.
        let (app, node) = fleet(AUTONOMOUS).await;
        db::subscribe(&app.db, "default", &subscription(None)).await.unwrap();
        publish(&app, 1).await;
        for _ in 0..100 {
            if record(&app).await.last_start_error.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(starts(&node, 1).await.is_empty());
        let err = record(&app).await.last_start_error.unwrap();
        assert!(err.contains("subscribe again with --start --cwd"), "{err}");
        let p = problems(&app.db).await;
        assert!(
            p[0].starts_with("sentry-errors@infra's subscription to errors (subject talira) couldn't start"),
            "{p:?}"
        );

        // The policy decides: a deny on start for the node's shell refuses it.
        let (app, node) = fleet(
            "version: 2\ndefault: allow\nask: []\ndeny:\n  - { who: \"-@infra\", can: start, to: \"sentry-errors@infra\" }\n",
        )
        .await;
        db::subscribe(&app.db, "default", &subscription(Some("/srv"))).await.unwrap();
        publish(&app, 1).await;
        for _ in 0..100 {
            if record(&app).await.last_start_error.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(starts(&node, 1).await.is_empty());
        assert!(record(&app).await.last_start_error.unwrap().contains("may not start"));
    }

    #[tokio::test]
    async fn closing_says_a_subscription_starts_it_again() {
        let (app, _) = fleet(AUTONOMOUS).await;
        assert!(close_note(&app, "default", "sentry-errors@infra").await.is_none());
        db::subscribe(&app.db, "default", &subscription(None)).await.unwrap();
        let note = close_note(&app, "default", "sentry-errors@infra").await.unwrap();
        assert_eq!(
            note,
            "sentry-errors@infra has a subscription that starts it again when an event comes: fleetlayer unsubscribe \
             errors --subject talira --target sentry-errors@infra to stop that"
        );
        // Subscribing again without --start turns it off.
        db::subscribe(&app.db, "default", &Subscription { start: None, ..subscription(None) }).await.unwrap();
        assert!(close_note(&app, "default", "sentry-errors@infra").await.is_none());
        assert_eq!(db::subscriptions(&app.db, "default").await.unwrap().len(), 1, "one row, changed");
    }

    #[test]
    fn a_start_needs_a_session_an_absolute_folder_and_a_known_harness() {
        assert!(check(&subscription(Some("/srv"))).is_ok());
        assert!(check(&subscription(Some("srv"))).is_err());
        let mut s = subscription(None);
        s.target = "plugin:runner@infra".into();
        assert!(check(&s).is_err());
        let mut s = subscription(None);
        s.start.as_mut().unwrap().harness = Some("vim".into());
        assert!(check(&s).is_err());
    }
}
