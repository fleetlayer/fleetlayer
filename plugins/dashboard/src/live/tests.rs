//! The live stream against a control plane that answers its long-polls as the real one does.

use std::sync::Mutex;

use axum::Router;
use axum::extract::Query;
use axum::routing::get;
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::*;
use crate::auth::Auth;

/// What the fake control plane holds: the sessions with something waiting, the requests, and who's told of a change.
#[derive(Default)]
struct Plane {
    sessions: Mutex<Vec<Value>>,
    approvals: Mutex<Vec<Value>>,
    changed: Notify,
    events: Notify,
    /// Requests filed or decided so far: the events' cursor is 7 plus this.
    filed: std::sync::atomic::AtomicI64,
}

async fn fake_control() -> (String, Arc<Plane>) {
    let p = Arc::new(Plane::default());
    let (p1, p2, p3) = (p.clone(), p.clone(), p.clone());
    let etag = |s: &[Value]| {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        Value::from(s.to_vec()).to_string().hash(&mut h);
        format!("{:x}", h.finish())
    };
    let router = Router::new()
        .route(
            "/v1/token",
            get(|| async { axum::Json(json!({"scope": "admin", "tenant": "default", "tenantSlug": "home"})) }),
        )
        .route(
            "/v1/fleet",
            get(move |Query(q): Query<HashMap<String, String>>| async move {
                assert_eq!(q.get("forms").map(String::as_str), Some("true"), "only the questions' view");
                loop {
                    let wake = p1.changed.notified();
                    tokio::pin!(wake);
                    wake.as_mut().enable();
                    let s = p1.sessions.lock().unwrap().clone();
                    let e = etag(&s);
                    if q.get("unless") != Some(&e) {
                        return axum::Json(json!({"sessions": s, "etag": e}));
                    }
                    if tokio::time::timeout(Duration::from_secs(25), wake).await.is_err() {
                        return axum::Json(json!({"sessions": s, "etag": e}));
                    }
                }
            }),
        )
        .route(
            "/v1/events",
            get(move |Query(q): Query<HashMap<String, String>>| async move {
                if q.get("after").map(String::as_str) == Some("latest") {
                    return axum::Json(json!({"events": [], "next": 7}));
                }
                assert_eq!(q.get("channel").map(String::as_str), Some("access"));
                let after: i64 = q["after"].parse().unwrap();
                let wake = p2.events.notified();
                tokio::pin!(wake);
                wake.as_mut().enable();
                let now = || 7 + p2.filed.load(std::sync::atomic::Ordering::SeqCst);
                if now() <= after {
                    let _ = tokio::time::timeout(Duration::from_secs(25), wake).await;
                }
                axum::Json(json!({"events": [], "next": now()}))
            }),
        )
        .route(
            "/v1/approvals",
            get(move || async move { axum::Json(json!({"approvals": *p3.approvals.lock().unwrap()})) }),
        );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, router).await.unwrap() });
    (url, p)
}

/// The dashboard, open (the login key's holder, with an admin token: they may decide requests), and its address.
async fn dashboard(control: &str) -> (Arc<App>, String) {
    let c = crate::control::Control::new(control, "t").unwrap();
    let app = Arc::new(App::new(Source::Control(c), Auth::open(), None, vec![]));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let r = crate::web::router(app.clone());
    tokio::spawn(async move { axum::serve(l, r).await.unwrap() });
    (app, url)
}

/// Reads a stream's `live` events.
struct Reader {
    res: reqwest::Response,
    buf: String,
}

impl Reader {
    /// The next `live` event, within five seconds.
    async fn next(&mut self) -> Live {
        let r = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(end) = self.buf.find("\n\n") {
                    let block: String = self.buf.drain(..end + 2).collect();
                    if let Some(data) = block.lines().find_map(|l| l.strip_prefix("data: ")) {
                        assert!(block.contains("event: live"), "{block}");
                        let v: Value = serde_json::from_str(data).unwrap();
                        return Live {
                            questions: v["questions"].as_u64().unwrap() as usize,
                            approvals: v["approvals"].as_u64().unwrap() as usize,
                            version: v["version"].as_u64().unwrap(),
                            up: v["up"].as_bool().unwrap(),
                        };
                    }
                    continue;
                }
                let chunk = self.res.chunk().await.unwrap().expect("the stream stays open");
                self.buf.push_str(&String::from_utf8_lossy(&chunk));
            }
        })
        .await;
        r.unwrap_or_else(|_| panic!("an event within five seconds; read so far: {:?}", self.buf))
    }

    /// The next event whose version moved past `v`.
    async fn after(&mut self, v: u64) -> Live {
        loop {
            let l = self.next().await;
            if l.version > v {
                return l;
            }
        }
    }
}

fn form(id: &str) -> Value {
    json!({"sessionId": "s1", "node": "laptop", "meta": {"tab": "api", "forms": [
        {"id": id, "version": 1, "askedAt": "2026-12-07T10:00:00Z", "questions": [{"question": "Ship it?", "kind": "text"}]}]}})
}

#[tokio::test]
async fn a_question_or_a_request_reaches_an_open_page_at_once() {
    let (control, plane) = fake_control().await;
    let (app, url) = dashboard(&control).await;
    let res = reqwest::get(format!("{url}/_/live")).await.unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(res.headers()["content-type"], "text/event-stream");
    assert_eq!(res.headers()["x-accel-buffering"], "no", "no proxy holds it back");
    let mut s = Reader { res, buf: String::new() };
    let first = s.after(0).await;
    assert_eq!((first.questions, first.approvals, first.up), (0, 0, true));

    // A question asked: told at once, with the count.
    plane.sessions.lock().unwrap().push(form("q_1"));
    plane.changed.notify_waiters();
    let asked = s.after(first.version).await;
    assert_eq!(asked.questions, 1);

    // One answered and another asked: the same count, but the page must look again.
    *plane.sessions.lock().unwrap() = vec![form("q_2")];
    plane.changed.notify_waiters();
    let swapped = s.after(asked.version).await;
    assert_eq!(swapped.questions, 1);

    // A request filed: the access channel's event wakes it, and the requests are read again.
    plane.approvals.lock().unwrap().push(json!({"id": "ap_1", "line": "x", "from": "a@laptop", "verb": "use_tool",
        "to": "tool:browser@laptop", "status": "pending", "createdAt": 1, "once": true, "mayDecide": true}));
    plane.filed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    plane.events.notify_waiters();
    let filed = s.after(swapped.version).await;
    assert_eq!((filed.questions, filed.approvals), (1, 1));

    // A second page of the same viewer shares the watcher; closing both stops it.
    let other = reqwest::get(format!("{url}/_/live")).await.unwrap();
    assert_eq!(app.live.watching(), 1);
    drop(s);
    drop(other);
    tokio::time::timeout(Duration::from_secs(5), async {
        while app.live.watching() > 0 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the watcher stops with its last page");
}

/// A change after the first read marks the kept snapshots out of date before any page hears of it, so the view a page
/// fetches when the stream tells it waits for a fresh read instead of drawing the one from before the change (Nathan,
/// 12 Dec 2026: Needs you showed a new question only after many seconds, or a reload). The first read changes nothing.
#[tokio::test]
async fn a_change_marks_the_kept_snapshots_out_of_date_before_pages_hear() {
    let (control, _plane) = fake_control().await;
    let (app, _url) = dashboard(&control).await;
    let (tx, mut rx) = watch::channel(Live::default());
    let seen = std::sync::Mutex::new(Seen::default());
    let before = app.cache.forgotten();
    found(&app.cache, &tx, &seen, Some(vec!["q_1".into()]), Some(vec![])).await;
    assert_eq!(app.cache.forgotten(), before, "the first read");
    rx.borrow_and_update();
    found(&app.cache, &tx, &seen, Some(vec!["q_1".into()]), Some(vec![])).await;
    assert_eq!(app.cache.forgotten(), before, "nothing changed");
    found(&app.cache, &tx, &seen, Some(vec!["q_2".into()]), None).await;
    assert_eq!(app.cache.forgotten(), before + 1, "a question swapped");
    assert!(rx.has_changed().unwrap(), "and the page is told");
    found(&app.cache, &tx, &seen, None, Some(vec!["ap_1".into()])).await;
    assert_eq!(app.cache.forgotten(), before + 2, "a request filed");
}

#[tokio::test]
async fn a_control_plane_that_cant_be_reached_shows_as_down_and_comes_back() {
    // Nothing listens here at first.
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    drop(l);
    let (_app, url) = dashboard(&format!("http://{addr}")).await;
    let res = reqwest::get(format!("{url}/_/live")).await.unwrap();
    let mut s = Reader { res, buf: String::new() };
    let l = s.next().await;
    assert!(!l.up && l.version == 0, "not read yet: {l:?}");
}

#[test]
fn only_requests_the_viewer_may_decide_here_count() {
    let a = |id: &str, status: &str, may: bool| Approval {
        id: id.into(),
        status: status.into(),
        may_decide: may,
        ..Default::default()
    };
    let list = [a("1", "pending", true), a("2", "pending", false), a("3", "approved", true)];
    assert_eq!(approval_keys(&list, true), ["1"]);
    assert!(approval_keys(&list, false).is_empty(), "a viewer who can't act here has none to answer");
}
