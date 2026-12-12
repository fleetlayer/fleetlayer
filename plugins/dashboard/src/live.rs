//! The live stream (sc-10659): `GET /_/live`, server-sent events that tell an open page at once when what waits on
//! its viewer changes: a question asked, answered or withdrawn (an agent's `fleetlayer ask`, or a session stopped on a
//! harness prompt), an approval requested or decided. The page then fetches its view again (`dashboard.js`); the
//! stream itself carries only counts, never what was asked.
//!
//! One watcher per viewer, shared by every page they have open and stopped when the last one closes. It waits on the
//! control plane, never re-reading on a timer: `GET /v1/fleet?forms=true&unless=&wait=` answers when the viewer's
//! questions change, and `GET /v1/events?channel=access&wait=` when a request is filed or decided, after which
//! `/v1/approvals` is read once. Both run as the viewer (the dashboard's token acting as the person), so a count never
//! includes what they may not see. A control plane that restarts is read again within seconds; the version then
//! moves if anything changed meanwhile, and a page that lost the stream refreshes once when it's back.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, Weak};
use std::time::Duration;

use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use tokio::sync::watch;

use crate::control::{Control, Failed};
use crate::model::{Approval, Session, Snapshot, Source};
use crate::web::App;

/// How long one wait on the control plane lasts (it answers sooner on a change).
const WAIT_S: u64 = 25;
/// A comment this often keeps proxies from closing a quiet stream.
const HEARTBEAT: Duration = Duration::from_secs(15);
/// How often an open stream checks that its viewer is still signed in.
const RECHECK: Duration = Duration::from_secs(60);
/// How soon a browser reconnects to a stream that dropped (a dashboard restarting).
const RETRY: Duration = Duration::from_secs(2);
/// The demo, which has no control plane to wait on, looks at its snapshot this often.
const DEMO_EVERY: Duration = Duration::from_secs(3);

/// What a page is told: the counts, and a version that moves whenever what waits on the viewer changed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Live {
    /// Questions waiting on the viewer, as the Questions page lists them.
    pub questions: usize,
    /// Pending requests the viewer may decide here.
    pub approvals: usize,
    /// 0 until the first read; then counts up on every change.
    pub version: u64,
    /// False while the control plane can't be read.
    pub up: bool,
}

/// Who a watcher reads for.
#[derive(Debug, Clone)]
pub struct Who {
    /// Their person ID (None: the login key's holder).
    pub person: Option<String>,
    /// The handle a form's `to` names.
    pub handle: Option<String>,
    /// Whose "Answered recently" leaves out what they just answered (`web::answered_by`); the watcher's key.
    pub answered_by: String,
    /// Whether they may decide requests here (`Powers::act`): otherwise no request counts as theirs to answer.
    pub act: bool,
}

/// What one viewer's watcher has seen: the keys of each kind, so a change of what waits moves the version even when
/// the count stays the same (one question answered, another asked).
#[derive(Default)]
struct Seen {
    questions: Option<Vec<String>>,
    approvals: Option<Vec<String>>,
}

/// One viewer's watcher; it stops when the last page holding it goes.
pub struct Watch {
    rx: watch::Receiver<Live>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The watchers, by viewer.
#[derive(Default)]
pub struct Hub(std::sync::Mutex<HashMap<String, Weak<Watch>>>);

impl Hub {
    /// The viewer's watcher, started if none runs.
    pub fn watch(&self, app: Arc<App>, who: Who) -> Arc<Watch> {
        let mut all = self.0.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|_, w| w.strong_count() > 0);
        if let Some(w) = all.get(&who.answered_by).and_then(Weak::upgrade) {
            return w;
        }
        let (tx, rx) = watch::channel(Live::default());
        let key = who.answered_by.clone();
        let task = tokio::spawn(run(app, who, Arc::new(tx)));
        let w = Arc::new(Watch { rx, task });
        all.insert(key, Arc::downgrade(&w));
        w
    }

    /// How many viewers are watched now.
    #[cfg(test)]
    pub fn watching(&self) -> usize {
        self.0.lock().unwrap().values().filter(|w| w.strong_count() > 0).count()
    }
}

/// Record what a read found: the counts, and a new version when the keys differ from the last read's. A change after
/// the first read also marks the dashboard's kept snapshots as out of date before the page hears of it, so the view
/// the page then fetches waits for a fresh read instead of showing the one from before the change (Nathan, 12 Dec
/// 2026: a question pinged his phone, and Needs you showed it only after many seconds, or a reload).
async fn found(
    cache: &crate::model::Cache,
    tx: &watch::Sender<Live>,
    seen: &std::sync::Mutex<Seen>,
    questions: Option<Vec<String>>,
    approvals: Option<Vec<String>>,
) {
    let (changed, news, q, a) = {
        let mut s = seen.lock().unwrap_or_else(|e| e.into_inner());
        let mut changed = false;
        let mut news = false;
        if let Some(q) = questions
            && s.questions.as_ref() != Some(&q)
        {
            news |= s.questions.is_some();
            s.questions = Some(q);
            changed = true;
        }
        if let Some(a) = approvals
            && s.approvals.as_ref() != Some(&a)
        {
            news |= s.approvals.is_some();
            s.approvals = Some(a);
            changed = true;
        }
        (changed, news, s.questions.as_ref().map_or(0, Vec::len), s.approvals.as_ref().map_or(0, Vec::len))
    };
    if news {
        cache.forget().await;
    }
    tx.send_if_modified(|l| {
        let before = l.clone();
        l.questions = q;
        l.approvals = a;
        l.up = true;
        if changed {
            l.version += 1;
        }
        *l != before
    });
}

fn down(tx: &watch::Sender<Live>) {
    tx.send_if_modified(|l| std::mem::replace(&mut l.up, false));
}

/// The keys of the questions waiting on `who` among `sessions`, as the Questions page lists them.
async fn question_keys(app: &App, who: &Who, sessions: Vec<Session>) -> Vec<String> {
    let now = crate::views::now_ms();
    let answered = app.answered.of(&who.answered_by, now).await;
    let s = Snapshot { sessions, ..Default::default() };
    crate::questions::waiting(&s, who.handle.as_deref(), &answered, now).iter().map(|w| w.key()).collect()
}

/// The IDs of the pending requests `who` may decide here.
pub fn approval_keys(approvals: &[Approval], act: bool) -> Vec<String> {
    if !act {
        return vec![];
    }
    approvals.iter().filter(|a| a.status == "pending" && a.may_decide).map(|a| a.id.clone()).collect()
}

/// A wait before trying the control plane again: 1, 2, then 4 seconds.
async fn back_off(tries: &mut u32) {
    *tries = (*tries + 1).min(3);
    tokio::time::sleep(Duration::from_secs(1 << (*tries - 1))).await;
}

async fn run(app: Arc<App>, who: Who, tx: Arc<watch::Sender<Live>>) {
    let seen = std::sync::Mutex::new(Seen::default());
    let Source::Control(c) = &app.source else {
        // The demo: its made-up fleet changes only when its clock does.
        loop {
            let s = app.cache.get(&app.source, who.person.as_deref()).await;
            let q = question_keys(&app, &who, s.sessions.clone()).await;
            found(&app.cache, &tx, &seen, Some(q), Some(approval_keys(&s.approvals, who.act))).await;
            tokio::time::sleep(DEMO_EVERY).await;
        }
    };
    tokio::join!(questions(&app, c, &who, &tx, &seen), approvals(&app, c, &who, &tx, &seen));
}

/// Wait on the viewer's questions: each answer is the view when it changed, or the same one after [`WAIT_S`].
async fn questions(app: &App, c: &Control, who: &Who, tx: &watch::Sender<Live>, seen: &std::sync::Mutex<Seen>) {
    let mut etag: Option<String> = None;
    let mut tries = 0;
    loop {
        let unless = etag.as_deref().map(|e| format!("&unless={e}")).unwrap_or_default();
        let path = format!("/v1/fleet?forms=true&wait={WAIT_S}{unless}");
        let wait = Duration::from_secs(if etag.is_some() { WAIT_S + 10 } else { 10 });
        match c.wait_for(&path, who.person.as_deref(), wait).await {
            Ok(v) => {
                tries = 0;
                etag = v["etag"].as_str().map(str::to_string);
                let sessions: Vec<Session> = serde_json::from_value(v["sessions"].clone()).unwrap_or_default();
                found(&app.cache, tx, seen, Some(question_keys(app, who, sessions).await), None).await;
            }
            Err(e) => {
                note(&e, "questions");
                etag = None;
                down(tx);
                back_off(&mut tries).await;
            }
        }
    }
}

/// Wait on the `access` channel's events (a request filed or decided), reading the viewer's requests after each.
async fn approvals(app: &App, c: &Control, who: &Who, tx: &watch::Sender<Live>, seen: &std::sync::Mutex<Seen>) {
    let person = who.person.as_deref();
    let mut next: Option<i64> = None;
    let mut tries = 0;
    loop {
        // Where the events stand before the read, so one filed in between still wakes the wait.
        if next.is_none() {
            match c.wait_for("/v1/events?after=latest", person, Duration::from_secs(10)).await {
                Ok(v) => next = v["next"].as_i64(),
                Err(e) => {
                    note(&e, "approvals");
                    down(tx);
                    back_off(&mut tries).await;
                    continue;
                }
            }
        }
        match c.wait_for("/v1/approvals", person, Duration::from_secs(10)).await {
            Ok(v) => {
                let list: Vec<Approval> = serde_json::from_value(v["approvals"].clone()).unwrap_or_default();
                found(&app.cache, tx, seen, None, Some(approval_keys(&list, who.act))).await;
            }
            Err(e) => {
                note(&e, "approvals");
                next = None;
                down(tx);
                back_off(&mut tries).await;
                continue;
            }
        }
        let path = format!("/v1/events?after={}&channel=access&wait={WAIT_S}", next.unwrap_or(0));
        match c.wait_for(&path, person, Duration::from_secs(WAIT_S + 10)).await {
            Ok(v) => {
                tries = 0;
                next = v["next"].as_i64().or(next);
            }
            Err(e) => {
                note(&e, "approvals");
                next = None;
                down(tx);
                back_off(&mut tries).await;
            }
        }
    }
}

fn note(e: &Failed, what: &str) {
    tracing::debug!("live {what}: {e}");
}

/// `GET /_/live`: the stream, as the signed-in viewer. Each message is a `live` event with [`Live`] as JSON: one at
/// once, then one per change. A comment every [`HEARTBEAT`] keeps it open through proxies; it ends when the viewer is
/// signed out (checked every [`RECHECK`]).
pub async fn stream(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    let v = match crate::web::viewer(&app, &headers, "/").await {
        Ok(v) => v,
        // EventSource gives up on a refusal; the page's slow poll then finds the sign-in gone and reloads.
        Err(r) => return (r.status(), "").into_response(),
    };
    let who = Who {
        person: crate::web::person_id(&v).map(str::to_string),
        handle: crate::web::handle(&v).map(str::to_string),
        answered_by: crate::web::answered_by(&v).to_string(),
        act: app.powers(&v).await.act,
    };
    let w = app.live.watch(app.clone(), who);
    let rx = w.rx.clone();
    struct St {
        rx: watch::Receiver<Live>,
        _w: Arc<Watch>,
        app: Arc<App>,
        headers: HeaderMap,
        first: bool,
        check_at: tokio::time::Instant,
    }
    let start = St { rx, _w: w, app, headers, first: true, check_at: tokio::time::Instant::now() + RECHECK };
    let events = futures_util::stream::unfold(start, |mut s| async move {
        if !std::mem::take(&mut s.first) {
            loop {
                tokio::select! {
                    r = s.rx.changed() => {
                        r.ok()?;
                        break;
                    }
                    () = tokio::time::sleep_until(s.check_at) => {
                        crate::web::viewer(&s.app, &s.headers, "/").await.ok()?;
                        s.check_at = tokio::time::Instant::now() + RECHECK;
                    }
                }
            }
        }
        let l = s.rx.borrow_and_update().clone();
        let e = Event::default().event("live").retry(RETRY).json_data(&l).unwrap_or_default();
        Some((Ok::<_, Infallible>(e), s))
    });
    let mut r = Sse::new(events).keep_alive(KeepAlive::new().interval(HEARTBEAT)).into_response();
    // No proxy may hold the stream back (nginx's buffering), and nothing caches it.
    let h = r.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache, no-store"));
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    r
}

#[cfg(test)]
mod tests;
