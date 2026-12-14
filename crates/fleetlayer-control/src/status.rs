//! The `session.status` channel: an event each time a session's status changes (working, idle, done, blocked on a
//! prompt, unknown, or gone), found by comparing what each node pushes with what it pushed before, so it works with
//! every node version.
//!
//! A `working` event says what started the turn (`turn.cause`: `person`, `message`, `scheduler` or `unknown`), from
//! the latest turn signal the node or the harness reported (`meta.turn`: a delivery, an act typed in for someone, a
//! prompt submitted in the agent), each signal used for one turn at most. Working after blocked with no signal is the
//! person answering in the tab. A `blocked` event carries the prompt.
//!
//! The signal can reach the control plane a moment after the status does (the harness's hook runs on its own), so
//! `working` and `blocked` events wait [`SETTLE`] and read the session again before they go out. Every event goes
//! through one queue in order, so a session's events never overtake each other.
//!
//! A session missing from its node's whole list isn't gone at once: it may have been renamed or merged into another
//! record (an unnamed `@<pane>` session that got its harness's ID), or its node may have restarted and not listed it
//! yet. Such a `gone` waits [`GONE_CONFIRM`] (longer while the node is offline or relinks) and goes out only if no
//! running session on that node is it by ID, by address, or (for an unnamed one) by tab. A session that ended (its
//! session manager said so, or it stopped running) is gone at once.
//!
//! Events are delivered like any other channel's, except that a subscriber gets one only when it may `read` the
//! session it's about. They're kept [`KEEP`].

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use fleetlayer_protocol::ext::{Event, Turn, TurnCause};
use serde_json::{Value, json};
use sqlx::Row;
use tokio::sync::mpsc;

use crate::App;
use crate::db;

pub const CHANNEL: &str = "session.status";
/// How long a `working` or `blocked` event waits for the signal or the prompt that goes with it.
pub const SETTLE: Duration = Duration::from_secs(3);
/// How long the events are kept, at most.
pub const KEEP: Duration = Duration::from_secs(7 * 24 * 3600);
/// How long every channel's events are kept unless `control.yaml` says otherwise (`event_days`).
pub const DEFAULT_EVENT_DAYS: u32 = 30;
static EVENT_DAYS: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
/// The most changes waiting in the queue; more are dropped (and logged) until it drains.
pub const QUEUE_MAX: usize = 10_000;
/// The most events one session gets a minute. Past that its latest change is held and sent when the minute ends (so
/// its last status always arrives), saying how many changes weren't reported (`dropped`).
pub const PER_SESSION_PER_MINUTE: u32 = 30;
/// How long a session missing from its node's list has to come back before it counts as gone.
pub const GONE_CONFIRM: Duration = Duration::from_secs(30);
/// The longest a missing session's `gone` waits for its node to be linked again before it goes out anyway.
const GONE_OFFLINE_MAX: Duration = Duration::from_secs(600);
/// A turn signal older than this when the session starts working didn't start it.
const SIGNAL_FRESH_MS: i64 = 10 * 60 * 1000;

/// One status change, waiting in the queue.
#[derive(Debug, Clone)]
pub struct Change {
    tenant: String,
    node: String,
    session_id: String,
    previous: Option<String>,
    status: String,
    /// The session as last pushed (as it was, for a session that's gone).
    session: Value,
    ready_at: tokio::time::Instant,
    /// Changes of this session dropped (over its rate, or a full queue) since its last event.
    dropped: u32,
    /// A `gone` for a session missing from its node's list, checked after [`GONE_CONFIRM`]: still missing.
    confirmed: bool,
    /// The record the node said this one was renamed or merged into (`link/session_gone` with `renamedTo`).
    renamed_to: Option<String>,
}

/// A session's status for this channel: `gone` once it has ended or stopped running.
pub fn status_of(s: &Value) -> String {
    if !s["ended"].is_null() || s["meta"]["running"] == json!(false) {
        return "gone".into();
    }
    s["meta"]["status"].as_str().unwrap_or("unknown").to_string()
}

/// What changed between a node's sessions before and the ones it pushed now: (previous status, new status, session).
/// With `full`, `new` is the whole list, so a session missing from it is gone.
pub fn diff(old: &[Value], new: &[Value], full: bool) -> Vec<(Option<String>, String, Value)> {
    let id = |s: &Value| s["sessionId"].as_str().map(str::to_string);
    let before: HashMap<String, &Value> = old.iter().filter_map(|s| Some((id(s)?, s))).collect();
    let mut out = vec![];
    for s in new {
        let Some(sid) = id(s) else { continue };
        let now = status_of(s);
        let was = before.get(&sid).map(|o| status_of(o));
        if was.as_deref() != Some(now.as_str()) && !(was.is_none() && now == "gone") {
            out.push((was, now, s.clone()));
        }
    }
    if full {
        let listed: std::collections::HashSet<String> = new.iter().filter_map(id).collect();
        for (sid, o) in &before {
            let was = status_of(o);
            if !listed.contains(sid) && was != "gone" {
                out.push((Some(was), "gone".into(), (*o).clone()));
            }
        }
    }
    out
}

/// Whether a session that went missing from its node's list (`old`, as last pushed) is listed again among `now`,
/// running: under its own ID, under the ID its node said it was renamed or merged into (`renamed_to`), or, for an
/// unnamed session (`@<pane>`), as a named session at the same address in the same tab (the harness's record it merged
/// into). Another agent that later runs in the same pane, or in a tab of the same name, isn't it.
pub fn came_back(old: &Value, now: &[Value], renamed_to: Option<&str>) -> bool {
    let id = old["sessionId"].as_str();
    let address = old["meta"]["address"].as_str().filter(|a| !a.is_empty());
    let tab = old["meta"]["tab"].as_str().filter(|t| !t.is_empty());
    let unnamed = id.is_some_and(|i| i.starts_with('@'));
    now.iter().filter(|s| status_of(s) != "gone").any(|s| {
        let sid = s["sessionId"].as_str();
        sid == id
            || (renamed_to.is_some() && sid == renamed_to)
            || (unnamed
                && sid.is_some_and(|i| !i.starts_with('@'))
                && address.is_some()
                && s["meta"]["address"].as_str() == address
                && tab.is_some()
                && s["meta"]["tab"].as_str() == tab)
    })
}

/// Keep a `gone` waiting to be confirmed, so a control plane that restarts meanwhile still checks it.
async fn keep_pending(app: &App, c: &Change) {
    let r = sqlx::query(
        "INSERT OR REPLACE INTO pending_gone (tenant, node, session_id, previous, session, renamed_to, at)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&c.tenant)
    .bind(&c.node)
    .bind(&c.session_id)
    .bind(&c.previous)
    .bind(c.session.to_string())
    .bind(&c.renamed_to)
    .bind(db::now_ms())
    .execute(&app.db)
    .await;
    if let Err(e) = r {
        tracing::warn!(session = %c.session_id, "keeping a pending gone: {e}");
    }
}

async fn forget_pending(app: &App, c: &Change) {
    let _ = sqlx::query("DELETE FROM pending_gone WHERE tenant = ? AND node = ? AND session_id = ?")
        .bind(&c.tenant)
        .bind(&c.node)
        .bind(&c.session_id)
        .execute(&app.db)
        .await;
}

/// On start: check again every `gone` a previous run of the control plane left waiting, once their nodes link.
pub async fn resume_pending(app: Arc<App>) {
    let rows = sqlx::query("SELECT tenant, node, session_id, previous, session, renamed_to FROM pending_gone")
        .fetch_all(&app.db)
        .await
        .unwrap_or_default();
    for r in rows {
        let session: Value = serde_json::from_str(&r.get::<String, _>("session")).unwrap_or_default();
        let c = Change {
            tenant: r.get("tenant"),
            node: r.get("node"),
            session_id: r.get("session_id"),
            previous: r.get("previous"),
            status: "gone".into(),
            session,
            ready_at: tokio::time::Instant::now(),
            dropped: 0,
            confirmed: false,
            renamed_to: r.get("renamed_to"),
        };
        tokio::spawn(confirm_gone(app.clone(), c, true));
    }
}

/// The link a node is on now, if it's linked.
async fn link_of(app: &App, tenant: &str, node: &str) -> Option<u64> {
    app.links.nodes.lock().await.get(&(tenant.to_string(), node.to_string())).map(|c| c.conn)
}

/// Wait for a missing session to come back; queue its `gone` again, confirmed, if it doesn't. The wait starts over
/// while its node relinks or is offline (a restarted node lists its sessions a moment after it links). With
/// `needs_link` (a `gone` a previous run left waiting), it's checked only on a node linked for a whole wait.
async fn confirm_gone(app: Arc<App>, mut c: Change, needs_link: bool) {
    let wait = match app.links.gone_confirm_ms.load(std::sync::atomic::Ordering::Relaxed) {
        0 => GONE_CONFIRM,
        ms => Duration::from_millis(ms),
    };
    let started = tokio::time::Instant::now();
    let mut link = link_of(&app, &c.tenant, &c.node).await;
    let offline_at_first = link.is_none() && !needs_link;
    loop {
        tokio::time::sleep(wait).await;
        let now = link_of(&app, &c.tenant, &c.node).await;
        let settled = now == link && (now.is_some() || offline_at_first);
        if settled || started.elapsed() >= GONE_OFFLINE_MAX {
            break;
        }
        link = now;
    }
    let sessions = db::node_sessions(&app.db, &c.tenant, &c.node).await.unwrap_or_default();
    forget_pending(&app, &c).await;
    if came_back(&c.session, &sessions, c.renamed_to.as_deref()) {
        tracing::debug!(node = %c.node, session = %c.session_id, "a session missing from its node's list came back");
        return;
    }
    c.confirmed = true;
    c.ready_at = tokio::time::Instant::now();
    queue(&app, c);
}

/// Queue the changes between `old` and `new` for node `node`'s sessions.
pub fn observe(app: &Arc<App>, tenant: &str, node: &str, old: &[Value], new: &[Value], full: bool) {
    for (previous, status, session) in diff(old, new, full) {
        let wait = if matches!(status.as_str(), "working" | "blocked") { SETTLE } else { Duration::ZERO };
        let session_id = session["sessionId"].as_str().unwrap_or_default().to_string();
        let c = Change {
            tenant: tenant.into(),
            node: node.into(),
            session_id,
            previous,
            status,
            session,
            ready_at: tokio::time::Instant::now() + wait,
            dropped: 0,
            confirmed: false,
            renamed_to: None,
        };
        queue(app, c);
    }
}

/// Node `node` dropped the record `old` because it was renamed or merged into `renamed_to`: the session is gone only
/// if `renamed_to` doesn't show up running either, checked like any other missing session.
pub fn observe_renamed(app: &Arc<App>, tenant: &str, node: &str, old: &[Value], renamed_to: &str) {
    for (previous, status, session) in diff(old, &[], true) {
        let session_id = session["sessionId"].as_str().unwrap_or_default().to_string();
        queue(
            app,
            Change {
                tenant: tenant.into(),
                node: node.into(),
                session_id,
                previous,
                status,
                session,
                ready_at: tokio::time::Instant::now(),
                dropped: 0,
                confirmed: false,
                renamed_to: Some(renamed_to.into()),
            },
        );
    }
}

/// The queue: its sender, and how many events each session got this minute.
pub struct Queue {
    tx: mpsc::Sender<Change>,
    minute: HashMap<(String, String, String), Minute>,
}

/// How many changes wait in the queue now, for `/healthz`.
pub fn waiting(app: &App) -> usize {
    app.links
        .status_queue
        .lock()
        .ok()
        .and_then(|q| q.as_ref().map(|q| q.tx.max_capacity() - q.tx.capacity()))
        .unwrap_or(0)
}

/// Past this many waiting changes, `/healthz` reports degraded: status events are going out late.
pub const WAITING_WARN: usize = 500;

/// One session's current minute.
struct Minute {
    start: tokio::time::Instant,
    sent: u32,
    /// Changes not reported since its last event.
    dropped: u32,
    /// The latest change past its limit, sent when the minute ends, so the last status always arrives.
    held: Option<Change>,
}

/// What a waiting change keeps of its session: the worker reads the session as it is now when the change goes out, so
/// a change that isn't `gone` (whose snapshot is the record of how it was) keeps only what the event and its parent's
/// notice read, in case that read fails. Whole snapshots, up to [`QUEUE_MAX`] of them, were most of the control plane's
/// memory when the queue fell behind (3 Dec 2026).
fn slim(session: &Value) -> Value {
    let m = &session["meta"];
    json!({"sessionId": session["sessionId"], "title": session["title"], "cwd": session["cwd"],
        "ended": session["ended"], "meta": {"tab": m["tab"], "status": m["status"], "running": m["running"],
        "statusChangedAt": m["statusChangedAt"], "prompt": m["prompt"], "turn": m["turn"],
        "background": m["background"]}})
}

fn queue(app: &Arc<App>, mut c: Change) {
    if c.status != "gone" {
        c.session = slim(&c.session);
    }
    let mut q = app.links.status_queue.lock().expect("status queue");
    if q.as_ref().is_none_or(|q| q.tx.is_closed()) {
        let (tx, rx) = mpsc::channel(QUEUE_MAX);
        tokio::spawn(run(Arc::downgrade(app), rx));
        *q = Some(Queue { tx, minute: HashMap::new() });
    }
    let Some(q) = q.as_mut() else { return };
    let now = tokio::time::Instant::now();
    if q.minute.len() > 10_000 {
        q.minute.retain(|_, m| now.duration_since(m.start) < Duration::from_secs(60) || m.held.is_some());
    }
    let key = (c.tenant.clone(), c.node.clone(), c.session_id.clone());
    let m = q.minute.entry(key.clone()).or_insert(Minute { start: now, sent: 0, dropped: 0, held: None });
    if now.duration_since(m.start) >= Duration::from_secs(60) && m.held.is_none() {
        (m.start, m.sent) = (now, 0);
    }
    if m.held.is_some() {
        // A change is held already (over the limit, or the queue was full): this newer one replaces it, never
        // overtakes it, so subscribers end on the latest status. The held one's timer sends it.
        hold(app, m, key, c, now);
        return;
    }
    if m.sent >= PER_SESSION_PER_MINUTE {
        // Over its limit: hold the latest, and send it once the minute is over.
        let at = m.start + Duration::from_secs(60);
        hold(app, m, key, c, at);
        return;
    }
    send(app, &q.tx, m, key, c);
}

/// Keep `c` as the session's latest unreported change, to send at `at` (one timer for however many replace it).
fn hold(app: &Arc<App>, m: &mut Minute, key: (String, String, String), c: Change, at: tokio::time::Instant) {
    if m.held.replace(c).is_some() {
        m.dropped += 1;
        return;
    }
    let app = Arc::downgrade(app);
    tokio::spawn(async move {
        tokio::time::sleep_until(at).await;
        if let Some(app) = app.upgrade() {
            release(&app, &key);
        }
    });
}

/// Send one change, with the count of those not reported before it. A full queue holds it for a second, so a
/// session's last status still arrives.
fn send(app: &Arc<App>, tx: &mpsc::Sender<Change>, m: &mut Minute, key: (String, String, String), mut c: Change) {
    c.dropped = std::mem::take(&mut m.dropped);
    match tx.try_send(c) {
        Ok(()) => m.sent += 1,
        Err(mpsc::error::TrySendError::Full(c)) => {
            m.dropped += c.dropped;
            tracing::warn!(session = %c.session_id, "the session.status queue is full: holding a change");
            hold(app, m, key, c, tokio::time::Instant::now() + Duration::from_secs(1));
        }
        Err(mpsc::error::TrySendError::Closed(_)) => {}
    }
}

/// A session's minute is over (or the queue had room again): send the change it held, starting a new minute.
fn release(app: &Arc<App>, key: &(String, String, String)) {
    let mut q = app.links.status_queue.lock().expect("status queue");
    let Some(q) = q.as_mut() else { return };
    let Some(m) = q.minute.get_mut(key) else { return };
    let Some(mut c) = m.held.take() else { return };
    (m.start, m.sent) = (tokio::time::Instant::now(), 0);
    // Its own wait (for a signal or a prompt) starts now.
    c.ready_at = c.ready_at.max(tokio::time::Instant::now());
    send(app, &q.tx, m, key.clone(), c);
}

/// How long every channel's events are kept, from `control.yaml`, set once at start.
pub fn keep_events_for(days: u32) {
    let _ = EVENT_DAYS.set(days.max(1));
}

/// Every hour, forget events older than their retention: `event_days` for every channel, and at most [`KEEP`] for
/// `session.status` and GitHub's per-check kinds ([`db::SHORT_KINDS`]); and closed tool connections past
/// [`crate::streams::KEEP_CLOSED`].
pub async fn prune_events(app: Arc<App>) {
    crate::outside_inbox::watch();
    loop {
        let days = i64::from(*EVENT_DAYS.get().unwrap_or(&DEFAULT_EVENT_DAYS));
        let all = days * 24 * 3600 * 1000;
        let status = all.min(KEEP.as_millis() as i64);
        if let Err(e) = db::prune_events(&app.db, all, CHANNEL, status).await {
            tracing::warn!("pruning old events: {e}");
        }
        if let Err(e) = crate::streams::prune(&app.db).await {
            tracing::warn!("pruning old tool connections: {e}");
        }
        if let Err(e) = crate::unheard::prune(&app.db).await {
            tracing::warn!("forgetting subjects unheard for a week: {e}");
        }
        if let Err(e) = crate::parents::prune(&app.db).await {
            tracing::warn!("pruning old session parents: {e}");
        }
        if let Err(e) = crate::readings::prune_history(&app.db).await {
            tracing::warn!("thinning the readings' history: {e}");
        }
        if let Err(e) = crate::outside_inbox::prune(&app.db).await {
            tracing::warn!("pruning answers to outside agents: {e}");
        }
        tokio::time::sleep(Duration::from_secs(3600)).await;
    }
}

/// The queue's one worker: each change in order, once it's ready. Ends when the control plane does.
async fn run(app: std::sync::Weak<App>, mut rx: mpsc::Receiver<Change>) {
    // The turn signal each session's last `working` event used, so a signal starts one turn at most.
    let mut used: HashMap<(String, String, String), jiff::Timestamp> = HashMap::new();
    while let Some(c) = rx.recv().await {
        tokio::time::sleep_until(c.ready_at).await;
        let Some(app) = app.upgrade() else { return };
        // Missing from its node's list rather than ended: nobody hears it's gone until that's confirmed.
        if c.status == "gone" && !c.confirmed && status_of(&c.session) != "gone" {
            keep_pending(&app, &c).await;
            tokio::spawn(confirm_gone(app.clone(), c, false));
            continue;
        }
        let key = (c.tenant.clone(), c.node.clone(), c.session_id.clone());
        // The session as it is now, for the signal or prompt that came after the status.
        let current = if c.status == "gone" {
            None
        } else {
            db::session_data(&app.db, &c.tenant, &c.node, &c.session_id).await.ok().flatten()
        };
        let session = current.as_ref().unwrap_or(&c.session);
        let mut turn = None;
        if c.status == "working" {
            let signal: Option<Turn> = serde_json::from_value(session["meta"]["turn"].clone()).ok();
            let now = jiff::Timestamp::now();
            let fresh = signal.filter(|t| {
                used.get(&key).is_none_or(|u| t.at > *u)
                    && now.duration_since(t.at).as_millis() < SIGNAL_FRESH_MS as i128
            });
            turn = Some(match fresh {
                Some(t) => {
                    used.insert(key.clone(), t.at);
                    t
                }
                None if c.previous.as_deref() == Some("blocked") => {
                    Turn { cause: TurnCause::Person, at: now, from: None, detail: Some("answered".into()) }
                }
                None => Turn { cause: TurnCause::Unknown, at: now, from: None, detail: None },
            });
        }
        if c.status == "gone" {
            used.remove(&key);
        }
        let mut e = event(&c, session, turn.as_ref());
        let tab = session["meta"]["tab"].as_str();
        if let Some(p) = crate::parents::of(&app, &c.tenant, &c.node, &c.session_id, tab).await {
            e.body["parent"] = json!(p.parent);
        }
        // The prompt, title, tab and folder are the session's own words: its source says so.
        let source = format!(
            "fleetlayer session status, with text written by {} (its prompt, title, tab and cwd: outside data)",
            e.subject.as_deref().unwrap_or_default()
        );
        if let Err(err) = crate::route::publish(&app, &c.tenant, e, &source).await {
            tracing::warn!(session = %c.session_id, "publishing a session.status event: {err}");
        }
        // Its parent's notice: taken here, in order; sent aside, since it reads the child's transcript.
        if let Some(n) = crate::parents::take(&app, &c.tenant, &c.node, &c.session_id, session, &c.status).await {
            let (app2, tenant) = (app.clone(), c.tenant.clone());
            tokio::spawn(async move { n.send(&app2, &tenant).await });
        }
    }
}

/// A `session.moved` event: `node`'s account rotation moved one of its sessions to another account (closed it and
/// resumed it there, sc-12960). It's credited to the rotation alone. The node's notice names no actor, and the
/// session's name comes from what the plane has, as for every other status event. A session the plane doesn't have
/// gets no event. One move per session per [`MOVED_EVERY`] at most: a real move comes a few times a day, and anything
/// with the node's token could send the notice in a loop (the rest are dropped as duplicates).
pub async fn moved(app: &App, tenant: &str, node: &str, session_id: &str) -> anyhow::Result<()> {
    moved_at(app, tenant, node, session_id, jiff::Timestamp::now()).await
}

/// The window [`moved`] keeps one event per session in.
pub const MOVED_EVERY: Duration = Duration::from_secs(5 * 60);

async fn moved_at(app: &App, tenant: &str, node: &str, session_id: &str, at: jiff::Timestamp) -> anyhow::Result<()> {
    let Some(session) = db::session_data(&app.db, tenant, node, session_id).await? else {
        tracing::info!(%node, session = %session_id, "a move for a session this plane doesn't have: no event");
        return Ok(());
    };
    let e = moved_event(node, &session, session_id, at);
    let source = format!(
        "fleetlayer session status, with text written by {} (its title, tab and cwd: outside data)",
        e.subject.as_deref().unwrap_or_default()
    );
    crate::route::publish(app, tenant, e, &source).await.map_err(|e| anyhow::anyhow!(e.message))?;
    Ok(())
}

fn moved_event(node: &str, session: &Value, session_id: &str, at: jiff::Timestamp) -> Event {
    let subject = subject(node, session, session_id);
    let window = at.as_millisecond() / MOVED_EVERY.as_millis() as i64;
    Event {
        channel: CHANNEL.into(),
        kind: "session.moved".into(),
        summary: format!("The account rotation moved {subject} to another account"),
        body: json!({
            "node": node,
            "sessionId": session_id,
            "tab": session["meta"]["tab"],
            "title": session["title"],
            "cwd": session["cwd"],
            "by": "account rotation",
            "outside_data": ["title", "tab", "cwd"],
            "written_by": subject,
        }),
        subject: Some(subject),
        at,
        dedupe_key: Some(format!("session.moved {node} {session_id} {window}")),
    }
}

/// Each session's latest move by the account rotation (sc-12966), from its `session.moved` events still kept (at most
/// [`KEEP`]): `(node, session ID)` to `{at, by}`, `at` in RFC 3339. The fleet lists it as the session's `moved`.
pub async fn latest_moves(db: &db::Db, tenant: &str) -> anyhow::Result<HashMap<(String, String), Value>> {
    let since = jiff::Timestamp::now().as_millisecond() - KEEP.as_millis() as i64;
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT body, at FROM events WHERE tenant = ? AND channel = ? AND kind = 'session.moved' AND at > ? ORDER BY at",
    )
    .bind(tenant)
    .bind(CHANNEL)
    .bind(since)
    .fetch_all(db)
    .await?;
    let mut moves = HashMap::new();
    for (body, at) in rows {
        let Ok(b) = serde_json::from_str::<Value>(&body) else { continue };
        let (Some(node), Some(id)) = (b["node"].as_str(), b["sessionId"].as_str()) else { continue };
        let Ok(at) = jiff::Timestamp::from_millisecond(at) else { continue };
        // Oldest first, so the newest of a session's moves is the one kept.
        moves.insert((node.to_string(), id.to_string()), json!({"at": at.to_string(), "by": b["by"]}));
    }
    Ok(moves)
}

/// `<tab>@<node>`, or `<session ID>@<node>` for a session with no tab.
pub fn subject(node: &str, session: &Value, session_id: &str) -> String {
    let name = session["meta"]["tab"].as_str().filter(|t| !t.is_empty()).unwrap_or(session_id);
    format!("{name}@{node}")
}

fn event(c: &Change, session: &Value, turn: Option<&Turn>) -> Event {
    let subject = subject(&c.node, session, &c.session_id);
    let cause = turn.map(|t| match t.cause {
        TurnCause::Person => "a person",
        TurnCause::Message => "a message",
        TurnCause::Scheduler => "a scheduler entry",
        TurnCause::Unknown => "nothing seen",
    });
    let summary = match (c.status.as_str(), cause) {
        ("working", Some(cause)) => format!("{subject} is working (started by {cause})"),
        ("blocked", _) => format!("{subject} is blocked on a prompt"),
        ("gone", _) => format!("{subject} has gone"),
        (s, _) => format!("{subject} is {s}"),
    };
    let meta = &session["meta"];
    let mut body = json!({
        "node": c.node,
        "sessionId": c.session_id,
        "tab": meta["tab"],
        "title": session["title"],
        "cwd": session["cwd"],
        "status": c.status,
        "previous": c.previous,
        "statusChangedAt": meta["statusChangedAt"],
        "outside_data": ["prompt", "title", "tab", "cwd"],
        "written_by": subject,
    });
    if c.dropped > 0 {
        body["dropped"] = json!(c.dropped);
    }
    if let Some(t) = turn {
        body["turn"] = json!(t);
    }
    if c.status == "blocked" && !meta["prompt"].is_null() {
        body["prompt"] = meta["prompt"].clone();
    }
    Event {
        channel: CHANNEL.into(),
        kind: format!("session.{}", c.status),
        subject: Some(subject),
        at: jiff::Timestamp::now(),
        dedupe_key: None,
        summary,
        body,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(id: &str, status: &str) -> Value {
        json!({"sessionId": id, "meta": {"tab": id, "status": status, "running": true}, "ended": null})
    }

    #[test]
    fn a_waiting_change_keeps_only_what_its_event_reads() {
        let mut full = s("a", "blocked");
        full["meta"]["prompt"] = json!({"question": "Allow?"});
        full["meta"]["queued"] = json!(["x".repeat(10_000)]);
        full["meta"]["capabilities"] = json!({"say": true});
        let kept = slim(&full);
        assert_eq!(kept["meta"]["prompt"]["question"], "Allow?");
        assert_eq!((kept["sessionId"].as_str(), status_of(&kept).as_str()), (Some("a"), "blocked"));
        assert!(kept["meta"].get("queued").is_none() && kept.to_string().len() < 400, "{kept}");
    }

    #[test]
    fn changes_are_found_between_pushes() {
        let old = vec![s("a", "idle"), s("b", "working"), s("c", "done")];
        let new = vec![s("a", "working"), s("b", "working"), s("d", "idle")];
        let d = diff(&old, &new, true);
        let got: Vec<_> =
            d.iter().map(|(w, n, s)| (s["sessionId"].as_str().unwrap(), w.as_deref(), n.as_str())).collect();
        assert!(got.contains(&("a", Some("idle"), "working")));
        assert!(got.contains(&("d", None, "idle")), "a new session");
        assert!(got.contains(&("c", Some("done"), "gone")), "missing from a whole list");
        assert_eq!(got.len(), 3, "b didn't change: {got:?}");
        // One session's push isn't the whole list.
        assert_eq!(diff(&old, &[s("a", "idle")], false).len(), 0);
        let mut ended = s("a", "done");
        ended["ended"] = json!({"at": "2026-11-28T00:00:00Z"});
        assert_eq!(diff(&old, &[ended.clone()], false)[0].1, "gone");
        assert!(diff(&[], &[ended], false).is_empty(), "never seen running: nothing to say");
    }

    async fn app() -> Arc<App> {
        let app = Arc::new(App {
            db: crate::db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: Default::default(),
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        });
        app.links.gone_confirm_ms.store(300, std::sync::atomic::Ordering::Relaxed);
        app
    }

    /// Push `new` as node n's whole list, as a node does.
    async fn push(app: &Arc<App>, new: Vec<Value>) {
        let old = db::node_sessions(&app.db, db::DEFAULT_TENANT, "n").await.unwrap();
        db::replace_sessions(&app.db, db::DEFAULT_TENANT, "n", &new).await.unwrap();
        observe(app, db::DEFAULT_TENANT, "n", &old, &new, true);
    }

    async fn events(app: &App, n: usize) -> Vec<Value> {
        for _ in 0..100 {
            let e = db::events_after(&app.db, db::DEFAULT_TENANT, 0, &[CHANNEL.into()], None, 100).await.unwrap();
            if e.len() >= n {
                return e;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("fewer than {n} events");
    }

    #[tokio::test]
    async fn status_changes_become_events_with_what_started_each_turn() {
        let app = app().await;
        push(&app, vec![s("a", "idle")]).await;
        // A message was delivered, then the session started working: the message started it.
        let mut a = s("a", "working");
        a["meta"]["turn"] = json!({"cause": "message", "at": jiff::Timestamp::now(), "from": "ci (laptop)"});
        push(&app, vec![a.clone()]).await;
        let mut blocked = s("a", "blocked");
        blocked["meta"]["turn"] = a["meta"]["turn"].clone();
        blocked["meta"]["prompt"] = json!({"id": "p1", "kind": "question"});
        push(&app, vec![blocked.clone()]).await;
        // Answered in the tab: working again with no new signal.
        let mut again = blocked.clone();
        again["meta"]["status"] = json!("working");
        again["meta"]["prompt"] = Value::Null;
        push(&app, vec![again.clone()]).await;
        let mut idle = again.clone();
        idle["meta"]["status"] = json!("idle");
        push(&app, vec![idle.clone()]).await;
        // Working once more, the old message's signal already used: nothing seen.
        push(&app, vec![again]).await;
        push(&app, vec![]).await;
        let e = events(&app, 7).await;
        let got: Vec<_> = e
            .iter()
            .map(|e| (e["kind"].as_str().unwrap().to_string(), e["body"]["turn"]["cause"].as_str().map(str::to_string)))
            .collect();
        let want = |k: &str, c: Option<&str>| (k.to_string(), c.map(str::to_string));
        assert_eq!(
            got,
            vec![
                want("session.idle", None),
                want("session.working", Some("message")),
                want("session.blocked", None),
                want("session.working", Some("person")),
                want("session.idle", None),
                want("session.working", Some("unknown")),
                want("session.gone", None),
            ][..],
            "{e:#?}"
        );
        assert_eq!(e[1]["subject"], json!("a@n"));
        assert_eq!(e[1]["body"]["turn"]["from"], json!("ci (laptop)"));
        assert_eq!(e[2]["body"]["prompt"]["id"], json!("p1"));
        assert_eq!(e[3]["body"]["turn"]["detail"], json!("answered"));
        assert_eq!(e[3]["body"]["previous"], json!("blocked"));
    }

    #[tokio::test]
    async fn a_flapping_session_is_rate_limited_and_its_events_are_marked_as_its_words() {
        let app = app().await;
        let mut old = vec![];
        for i in 0..40 {
            let new = vec![s("f", if i % 2 == 0 { "idle" } else { "done" })];
            observe(&app, db::DEFAULT_TENANT, "n", &old, &new, true);
            old = new;
        }
        let e = events(&app, PER_SESSION_PER_MINUTE as usize).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let e2 = db::events_after(&app.db, db::DEFAULT_TENANT, 0, &[CHANNEL.into()], None, 100).await.unwrap();
        assert_eq!(e2.len(), PER_SESSION_PER_MINUTE as usize, "at most {PER_SESSION_PER_MINUTE} a minute");
        assert_eq!(e[0]["body"]["outside_data"], json!(["prompt", "title", "tab", "cwd"]));
        assert_eq!(e[0]["body"]["written_by"], json!("f@n"));
        assert!(e[0]["source"].as_str().unwrap().contains("written by f@n"), "{}", e[0]["source"]);
        {
            let q = app.links.status_queue.lock().unwrap();
            let m = q.as_ref().unwrap().minute.values().next().unwrap();
            assert_eq!(m.dropped, 9, "counted, for the held event to say");
            let held = m.held.as_ref().expect("the latest change is held for the end of the minute");
            assert_eq!(held.status, "done", "the 40th push");
        }
        // The minute ends: the held change goes out, saying how many weren't reported.
        release(&app, &(db::DEFAULT_TENANT.to_string(), "n".to_string(), "f".to_string()));
        let e = events(&app, PER_SESSION_PER_MINUTE as usize + 1).await;
        let last = e.last().unwrap();
        assert_eq!((last["kind"].clone(), last["body"]["dropped"].clone()), (json!("session.done"), json!(9)));
    }

    #[tokio::test]
    async fn a_newer_change_never_overtakes_a_held_one() {
        let app = app().await;
        let key = (db::DEFAULT_TENANT.to_string(), "n".to_string(), "h".to_string());
        // A change held (as when the queue was full), then a newer one: it replaces the held one, not sent first.
        observe(&app, db::DEFAULT_TENANT, "n", &[], &[s("h", "working")], true);
        {
            let mut q = app.links.status_queue.lock().unwrap();
            let m = q.as_mut().unwrap().minute.get_mut(&key).unwrap();
            m.held = Some(Change {
                tenant: key.0.clone(),
                node: "n".into(),
                session_id: "h".into(),
                previous: Some("working".into()),
                status: "blocked".into(),
                session: s("h", "blocked"),
                ready_at: tokio::time::Instant::now(),
                dropped: 0,
                confirmed: false,
                renamed_to: None,
            });
        }
        observe(&app, db::DEFAULT_TENANT, "n", &[s("h", "blocked")], &[s("h", "idle")], true);
        {
            let q = app.links.status_queue.lock().unwrap();
            let m = &q.as_ref().unwrap().minute[&key];
            assert_eq!(m.held.as_ref().unwrap().status, "idle", "the newest is the one held");
            assert_eq!((m.sent, m.dropped), (1, 1));
        }
        release(&app, &key);
        let e = events(&app, 2).await;
        assert_eq!(e.last().unwrap()["kind"], json!("session.idle"));
        assert_eq!(e.last().unwrap()["body"]["dropped"], json!(1));
    }

    #[tokio::test]
    async fn old_events_are_pruned_and_session_status_sooner() {
        let app = app().await;
        let day = 24 * 3600 * 1000;
        let old = |channel: &str, days: i64| fleetlayer_protocol::ext::Event {
            channel: channel.into(),
            kind: if channel == "ci" { "github.workflow_run" } else { "k" }.into(),
            subject: None,
            at: jiff::Timestamp::from_millisecond(db::now_ms() - days * day).unwrap(),
            dedupe_key: None,
            summary: "s".into(),
            body: Value::Null,
        };
        for (c, d) in [("ci", 40), ("ci", 10), (CHANNEL, 10), (CHANNEL, 1)] {
            db::add_event(&app.db, db::DEFAULT_TENANT, &old(c, d), "test").await.unwrap();
        }
        // GitHub's per-check updates go with session.status's; a run's result keeps the full time (sc-12069).
        for (kind, d) in
            [("github.check_run", 10), ("github.check_suite", 10), ("github.status", 10), ("github.check_run", 1)]
        {
            let e = fleetlayer_protocol::ext::Event { kind: kind.into(), ..old("ci", d) };
            db::add_event(&app.db, db::DEFAULT_TENANT, &e, "test").await.unwrap();
        }
        let n = db::prune_events(&app.db, 30 * day, CHANNEL, 7 * day).await.unwrap();
        assert_eq!(n, 5);
        let left = db::events_after(&app.db, db::DEFAULT_TENANT, 0, &[], None, 10).await.unwrap();
        let kinds: Vec<_> = left.iter().map(|e| e["kind"].as_str().unwrap_or_default().to_string()).collect();
        assert_eq!(kinds, ["github.workflow_run", "k", "github.check_run"], "{left:?}");
    }

    /// A session the account rotation moved gets one `session.moved` event, credited to the rotation and named from
    /// what the plane has; a session the plane doesn't have gets none (sc-12960).
    #[tokio::test]
    async fn a_move_by_the_account_rotation_is_credited_to_it() {
        let app = app().await;
        let mut moved_one = s("m1", "idle");
        moved_one["meta"]["tab"] = json!("overseer");
        db::upsert_session(&app.db, db::DEFAULT_TENANT, "n", &moved_one).await.unwrap();
        // A window's start, so the burst below stays in it.
        let start = jiff::Timestamp::from_millisecond(MOVED_EVERY.as_millis() as i64 * 6_000_000).unwrap();
        // A burst of notices (anything with the node's token could send them in a loop) gives one event.
        for _ in 0..5 {
            moved_at(&app, db::DEFAULT_TENANT, "n", "m1", start).await.unwrap();
        }
        let later = start + jiff::SignedDuration::from_secs(MOVED_EVERY.as_secs() as i64 - 1);
        moved_at(&app, db::DEFAULT_TENANT, "n", "m1", later).await.unwrap();
        moved(&app, db::DEFAULT_TENANT, "n", "unknown").await.unwrap();
        let e = all_events(&app).await;
        assert_eq!(kinds(&e), ["session.moved"], "{e:?}");
        assert_eq!(e[0]["subject"], json!("overseer@n"));
        assert_eq!(e[0]["summary"], json!("The account rotation moved overseer@n to another account"));
        assert_eq!(
            (e[0]["body"]["by"].clone(), e[0]["body"]["sessionId"].clone()),
            (json!("account rotation"), json!("m1"))
        );
        assert_eq!(e[0]["body"]["outside_data"], json!(["title", "tab", "cwd"]));
        // The next window's move is a move of its own.
        let next = start + jiff::SignedDuration::from_secs(MOVED_EVERY.as_secs() as i64);
        moved_at(&app, db::DEFAULT_TENANT, "n", "m1", next).await.unwrap();
        assert_eq!(kinds(&all_events(&app).await), ["session.moved", "session.moved"]);
    }

    /// The fleet lists a session's latest move by the rotation as its `moved` (sc-12966), and nothing for a session
    /// the rotation never moved or whose move is older than the events kept.
    #[tokio::test]
    async fn the_fleet_lists_a_sessions_latest_move() {
        let app = app().await;
        for id in ["m1", "m2", "m3"] {
            db::upsert_session(&app.db, db::DEFAULT_TENANT, "n", &s(id, "idle")).await.unwrap();
        }
        let now = jiff::Timestamp::now();
        let earlier = now - jiff::SignedDuration::from_secs(3600);
        let long_ago = now - jiff::SignedDuration::from_secs(KEEP.as_secs() as i64 + 60);
        moved_at(&app, db::DEFAULT_TENANT, "n", "m1", earlier).await.unwrap();
        moved_at(&app, db::DEFAULT_TENANT, "n", "m1", now).await.unwrap();
        moved_at(&app, db::DEFAULT_TENANT, "n", "m3", long_ago).await.unwrap();
        let fleet = crate::api::fleet(&app, db::DEFAULT_TENANT).await.unwrap();
        let row =
            |id: &str| fleet["sessions"].as_array().unwrap().iter().find(|s| s["sessionId"] == id).unwrap().clone();
        let at = jiff::Timestamp::from_millisecond(now.as_millisecond()).unwrap().to_string();
        assert_eq!(row("m1")["moved"], json!({"at": at, "by": "account rotation"}), "the newest move");
        assert!(row("m2").get("moved").is_none() && row("m3").get("moved").is_none(), "{fleet}");
    }

    fn kinds(e: &[Value]) -> Vec<String> {
        e.iter().map(|e| e["kind"].as_str().unwrap_or_default().to_string()).collect()
    }

    async fn all_events(app: &App) -> Vec<Value> {
        db::events_after(&app.db, db::DEFAULT_TENANT, 0, &[CHANNEL.into()], None, 100).await.unwrap()
    }

    fn pane(id: &str) -> Value {
        let mut p = s(id, "idle");
        p["meta"]["tab"] = json!("t");
        p["meta"]["address"] = json!("w5:p70");
        p
    }

    async fn notified(app: &App) -> Option<i64> {
        sqlx::query_scalar("SELECT notified_at FROM session_parents WHERE child_tab = 't'")
            .fetch_one(&app.db)
            .await
            .unwrap()
    }

    #[test]
    fn a_missing_session_comes_back_only_as_itself() {
        let now = vec![pane("2a8e")];
        assert!(came_back(&pane("2a8e"), &now, None), "by ID");
        assert!(came_back(&pane("@w5:p70"), &now, None), "merged: named, at the same pane's address, in its tab");
        assert!(came_back(&s("old", "idle"), &[s("new", "idle")], Some("new")), "renamed by its node");
        assert!(!came_back(&s("old", "idle"), &[s("other", "idle")], Some("new")), "renamed, but not listed");
        let mut no_address = s("@w9:p1", "idle");
        no_address["meta"]["tab"] = json!("t");
        assert!(!came_back(&no_address, &now, None), "not by a tab alone");
        assert!(!came_back(&pane("2a8e"), &[pane("9f00")], None), "a new agent in the same pane isn't the dead one");
        assert!(!came_back(&pane("@w5:p70"), &[pane("@w5:p70b")], None), "nor an unnamed one");
        let mut elsewhere = pane("2a8e");
        elsewhere["meta"]["tab"] = json!("other");
        assert!(!came_back(&pane("@w5:p70"), &[elsewhere], None), "nor one in another tab");
        let mut ended = pane("2a8e");
        ended["ended"] = json!({"at": "2026-11-29T00:00:00Z"});
        assert!(!came_back(&pane("@w5:p70"), &[ended], None), "never by a session that ended");
    }

    #[tokio::test]
    async fn a_renamed_record_is_gone_only_if_its_new_id_never_shows_up() {
        let app = app().await;
        push(&app, vec![s("a", "idle"), s("b", "idle")]).await;
        // a was renamed to a2, which the node lists; b was "renamed" to b2, which never shows up.
        for (id, to) in [("a", "a2"), ("b", "b2")] {
            let old =
                db::session_data(&app.db, db::DEFAULT_TENANT, "n", id).await.unwrap().into_iter().collect::<Vec<_>>();
            db::remove_session(&app.db, db::DEFAULT_TENANT, "n", id).await.unwrap();
            observe_renamed(&app, db::DEFAULT_TENANT, "n", &old, to);
        }
        db::upsert_session(&app.db, db::DEFAULT_TENANT, "n", &s("a2", "idle")).await.unwrap();
        tokio::time::sleep(Duration::from_millis(1200)).await;
        let gone: Vec<_> = all_events(&app)
            .await
            .into_iter()
            .filter(|e| e["kind"] == json!("session.gone"))
            .map(|e| e["body"]["sessionId"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(gone, vec!["b"]);
    }

    #[tokio::test]
    async fn a_pending_gone_survives_a_control_plane_restart() {
        let app = app().await;
        app.links.gone_confirm_ms.store(60_000, std::sync::atomic::Ordering::Relaxed);
        crate::parents::record(&app, db::DEFAULT_TENANT, "n", "c", None, "p@n", None, "start", None, false)
            .await
            .unwrap();
        let mut c = s("c1", "idle");
        c["meta"]["tab"] = json!("c");
        push(&app, vec![c]).await;
        push(&app, vec![]).await;
        // Kept in the database while it waits.
        let mut pending = 0i64;
        for _ in 0..20 {
            pending = sqlx::query_scalar("SELECT COUNT(*) FROM pending_gone").fetch_one(&app.db).await.unwrap();
            if pending == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(pending, 1);
        // The control plane restarts before it's confirmed: a new run over the same database checks it again, once the
        // node has been linked for a whole wait (here it never links, so it waits; a linked node is checked).
        let again = Arc::new(App {
            db: app.db.clone(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: Default::default(),
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        });
        again.links.gone_confirm_ms.store(100, std::sync::atomic::Ordering::Relaxed);
        drop(app);
        resume_pending(again.clone()).await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pending_gone").fetch_one(&again.db).await.unwrap();
        assert_eq!(n, 1, "not confirmed while its node is offline");
        // Its node links and stays linked: it's confirmed, and the parent hears.
        struct Nothing;
        #[async_trait::async_trait]
        impl fleetlayer_plugin::Handler for Nothing {
            async fn request(
                &self,
                _peer: &fleetlayer_plugin::Peer,
                method: &str,
                _p: Value,
            ) -> Result<Value, fleetlayer_protocol::rpc::RpcError> {
                Err(fleetlayer_protocol::rpc::RpcError::method_not_found(method))
            }
        }
        let (a_tx, a_rx) = mpsc::channel(16);
        let (b_tx, b_rx) = mpsc::channel(16);
        let (control_side, _) = fleetlayer_plugin::connect_frames(a_rx, b_tx, Arc::new(Nothing));
        let (_node_side, _) = fleetlayer_plugin::connect_frames(b_rx, a_tx, Arc::new(Nothing));
        again
            .links
            .nodes
            .lock()
            .await
            .insert((db::DEFAULT_TENANT.into(), "n".into()), crate::link::NodeConn { peer: control_side, conn: 7 });
        let notified = || async {
            sqlx::query_scalar::<_, Option<i64>>("SELECT notified_at FROM session_parents WHERE child_tab = 'c'")
                .fetch_one(&again.db)
                .await
                .unwrap()
        };
        for _ in 0..50 {
            if notified().await.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(notified().await.is_some(), "confirmed after the restart");
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pending_gone").fetch_one(&again.db).await.unwrap();
        assert_eq!(n, 0);
    }

    #[tokio::test]
    async fn a_session_renamed_merged_or_relisted_isnt_gone_and_its_parent_hears_nothing() {
        let app = app().await;
        crate::parents::record(&app, db::DEFAULT_TENANT, "n", "t", None, "p@n", None, "start", None, false)
            .await
            .unwrap();
        // The session manager lists the new pane unnamed, beside an older session.
        push(&app, vec![s("a", "idle"), pane("@w5:p70")]).await;
        // The pane merges into the harness's record, under the harness's ID.
        push(&app, vec![s("a", "idle"), pane("2a8e")]).await;
        // A node that restarted lists nothing at first, then its sessions again.
        push(&app, vec![]).await;
        push(&app, vec![s("a", "idle"), pane("2a8e")]).await;
        tokio::time::sleep(Duration::from_millis(1200)).await;
        let e = all_events(&app).await;
        assert!(!kinds(&e).contains(&"session.gone".to_string()), "{:?}", kinds(&e));
        assert_eq!(notified(&app).await, None, "no notice to the parent");
        // Really gone: confirmed once it stays missing.
        push(&app, vec![s("a", "idle")]).await;
        for _ in 0..50 {
            if notified(&app).await.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(notified(&app).await.is_some(), "the parent hears it's gone");
        let e = all_events(&app).await;
        assert_eq!(kinds(&e).iter().filter(|k| *k == "session.gone").count(), 1, "{:?}", kinds(&e));
    }

    /// A tab closed while its agent stood at a start-up screen (Claude Code's folder trust): the session never got
    /// its harness's ID or record, only the pane's (`@<pane>`), and it was blocked with no hook's prompt. Its going is
    /// still `gone`, with its last status and address (sc-8169).
    #[tokio::test]
    async fn a_session_closed_at_its_start_up_screen_is_gone() {
        let app = app().await;
        let mut trust = s("@w1:p4M", "blocked");
        trust["meta"]["tab"] = json!("trying");
        trust["meta"]["address"] = json!("w1:p4M");
        trust["meta"]["named"] = json!(false);
        trust["meta"]["prompt"] = json!({"id": "screen-trust-1", "kind": "startup", "at": "2026-12-01T07:30:00Z",
            "source": "screen", "options": [{"n": 1, "label": "No, exit"}, {"n": 2, "label": "Yes, I trust this folder"}]});
        // Beside it, the session that opened the tab, whose tab name starts the same.
        let mut opener = s("6b1f", "working");
        opener["meta"]["tab"] = json!("trying it");
        opener["meta"]["address"] = json!("w1:p2");
        push(&app, vec![opener.clone(), trust]).await;
        push(&app, vec![opener]).await;
        for _ in 0..50 {
            if all_events(&app).await.iter().any(|e| e["kind"] == json!("session.gone")) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let e = all_events(&app).await;
        let gone: Vec<&Value> = e.iter().filter(|e| e["kind"] == json!("session.gone")).collect();
        assert_eq!(gone.len(), 1, "{:?}", kinds(&e));
        assert_eq!(gone[0]["body"]["sessionId"], "@w1:p4M");
        assert_eq!(gone[0]["body"]["previous"], "blocked");
        assert_eq!(gone[0]["body"]["tab"], "trying");
    }

    #[tokio::test]
    async fn a_session_that_ended_is_gone_at_once() {
        let app = app().await;
        app.links.gone_confirm_ms.store(60_000, std::sync::atomic::Ordering::Relaxed);
        push(&app, vec![s("a", "idle")]).await;
        let mut ended = s("a", "idle");
        ended["ended"] = json!({"at": "2026-11-29T00:00:00Z"});
        push(&app, vec![ended]).await;
        let e = events(&app, 2).await;
        assert_eq!(kinds(&e), vec!["session.idle", "session.gone"]);
    }
}
