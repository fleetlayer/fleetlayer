//! The whole plugin against a fake Slack: the Web API methods it calls and a Socket Mode WebSocket, served by axum on
//! localhost. It checks what only the real loop shows: an envelope is acknowledged after its items are saved, a
//! `disconnect` opens a new connection, what's saved reaches the node, and the answers go back to Slack.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use axum::Router;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use serde_json::{Value, json};

use crate::bot::{self, Node, Shared};
use crate::config::Config;

#[derive(Default)]
struct Fake {
    addr: StdMutex<Option<SocketAddr>>,
    /// Envelope IDs the plugin acknowledged.
    acks: StdMutex<Vec<String>>,
    /// Every Web API call: (method, body or query).
    calls: StdMutex<Vec<(String, Value)>>,
    /// Socket Mode connections opened.
    connections: StdMutex<u32>,
    /// The bot is in the alerts channel.
    in_alerts: StdMutex<bool>,
}

fn envelope(id: &str, event: Value) -> String {
    json!({"type": "events_api", "envelope_id": id, "payload": {"type": "event_callback", "event": event}}).to_string()
}

async fn socket(mut ws: WebSocket, fake: Arc<Fake>) {
    let n = {
        let mut c = fake.connections.lock().unwrap();
        *c += 1;
        *c
    };
    let _ = ws.send(Message::Text(json!({"type": "hello"}).to_string().into())).await;
    if n == 1 {
        let alert = json!({"type": "message", "channel": "C0ALERTS01", "channel_type": "channel", "bot_id": "B0ALERT001",
                           "subtype": "bot_message", "username": "Alertmanager", "text": "", "ts": "1700000000.000100",
                           "attachments": [{"title": "[FIRING:1] DiskFull", "text": "nas at 97%"}]});
        let mention = json!({"type": "app_mention", "channel": "C0SUPPORT1", "user": "U012ABCDEF",
                             "text": "<@UBOT000001> why is the nas full?", "ts": "1700000000.000200"});
        let stranger = json!({"type": "app_mention", "channel": "C0SUPPORT1", "user": "U999ABCDEF",
                              "text": "<@UBOT000001> let me in", "ts": "1700000000.000300"});
        for (id, ev) in [("e1", alert), ("e2", mention), ("e3", stranger)] {
            let _ = ws.send(Message::Text(envelope(id, ev).into())).await;
        }
        // Wait for the three acks, then ask for a new connection, as Slack does every few hours.
        for _ in 0..50 {
            if fake.acks.lock().unwrap().len() >= 3 {
                break;
            }
            match tokio::time::timeout(Duration::from_millis(100), ws.recv()).await {
                Ok(Some(Ok(Message::Text(t)))) => {
                    let v: Value = serde_json::from_str(&t).unwrap();
                    fake.acks.lock().unwrap().push(v["envelope_id"].as_str().unwrap().to_string());
                }
                Ok(None) => return,
                _ => {}
            }
        }
        let _ = ws
            .send(Message::Text(json!({"type": "disconnect", "reason": "refresh_requested"}).to_string().into()))
            .await;
    }
    while let Some(Ok(m)) = ws.recv().await {
        if let Message::Text(t) = m {
            let v: Value = serde_json::from_str(&t).unwrap();
            if let Some(id) = v["envelope_id"].as_str() {
                fake.acks.lock().unwrap().push(id.to_string());
            }
        }
    }
}

async fn api(State(fake): State<Arc<Fake>>, Path(method): Path<String>, req: axum::extract::Request) -> Response {
    let query = req.uri().query().unwrap_or_default().to_string();
    let body = axum::body::to_bytes(req.into_body(), 1 << 20).await.unwrap();
    let args: Value = if body.is_empty() { json!({"query": query}) } else { serde_json::from_slice(&body).unwrap() };
    fake.calls.lock().unwrap().push((method.clone(), args));
    let addr = fake.addr.lock().unwrap().unwrap();
    let v = match method.as_str() {
        "apps.connections.open" => json!({"ok": true, "url": format!("ws://{addr}/ws")}),
        "auth.test" => json!({"ok": true, "user_id": "UBOT000001", "bot_id": "B0BOT00001", "user": "fleetlayer",
                              "team": "Acme", "url": "https://acme.slack.com/"}),
        "conversations.info" => {
            let alerts = query.contains("C0ALERTS01");
            let member = !alerts || *fake.in_alerts.lock().unwrap();
            json!({"ok": true, "channel": {"name": if alerts { "alerts" } else { "support" }, "is_member": member}})
        }
        "conversations.history" => json!({"ok": true, "messages": []}),
        "users.info" => json!({"ok": true, "user": {"name": "sam", "profile": {"display_name": "Sam"}}}),
        "chat.postMessage" => json!({"ok": true, "ts": "1700000099.000100"}),
        "reactions.add" => json!({"ok": true}),
        _ => json!({"ok": false, "error": "unknown_method"}),
    };
    axum::Json(v).into_response()
}

async fn serve(fake: Arc<Fake>) -> SocketAddr {
    let app = Router::new()
        .route("/api/{method}", any(api))
        .route(
            "/ws",
            get(|ws: WebSocketUpgrade, State(f): State<Arc<Fake>>| async move { ws.on_upgrade(move |s| socket(s, f)) }),
        )
        .with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    *fake.addr.lock().unwrap() = Some(addr);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

fn token_file(dir: &std::path::Path, name: &str, token: &str) -> String {
    let p = dir.join(name);
    std::fs::write(&p, token).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    p.display().to_string()
}

#[derive(Default)]
struct FakeNode {
    sent: StdMutex<Vec<(String, String)>>,
    asked: StdMutex<Vec<(String, String, String)>>,
}

#[async_trait::async_trait]
impl Node for FakeNode {
    async fn may(
        &self,
        tenant: &str,
        person: &str,
        route: &str,
    ) -> Result<bot::May, fleetlayer_protocol::rpc::RpcError> {
        self.asked.lock().unwrap().push((tenant.into(), person.into(), route.into()));
        Ok(bot::May::Yes)
    }
    async fn send(&self, to: &str, text: &str) -> Result<(), fleetlayer_protocol::rpc::RpcError> {
        self.sent.lock().unwrap().push((to.into(), text.into()));
        Ok(())
    }
}

async fn until(what: &str, mut f: impl FnMut() -> bool) {
    for _ in 0..200 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test]
async fn events_and_mentions_go_through_the_real_loop() {
    let fake = Arc::new(Fake { in_alerts: StdMutex::new(true), ..Default::default() });
    let addr = serve(fake.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let cfg: Config = serde_json::from_value(json!({
        "bot_token_file": token_file(dir.path(), "bot", "xoxb-test"),
        "app_token_file": token_file(dir.path(), "app", "xapp-test"),
        "api_url": format!("http://127.0.0.1:{}/api/", addr.port()),
        "state_dir": dir.path().join("state").display().to_string(),
        "tenant": "acme",
        "tool": "slack",
        "people": {"U012ABCDEF": "sam"},
        "channels": [
            {"id": "C0ALERTS01", "channel": "alerts"},
            {"id": "C0SUPPORT1", "session": "support@server"}
        ]
    }))
    .unwrap();
    let convs = cfg.check().unwrap();
    let shared = Arc::new(Shared::new(cfg, convs, dir.path().into(), Some("slack@server".into())));
    tokio::spawn(bot::run(shared.clone()));

    until("three acks", || fake.acks.lock().unwrap().len() >= 3).await;
    // Acknowledged only once saved: the queues already hold them.
    assert_eq!(shared.events.lock().await.len(), 1);
    assert_eq!(shared.sends.lock().await.len(), 1, "the stranger's mention isn't queued");
    until("a second connection after disconnect", || *fake.connections.lock().unwrap() >= 2).await;
    let (problem, detail) = shared.status().await;
    assert_eq!(problem, None, "{detail}");
    // The stranger was told, in the thread.
    until("the turn-away answer", || {
        fake.calls.lock().unwrap().iter().any(|(m, b)| m == "chat.postMessage" && b["thread_ts"] == "1700000000.000300")
    })
    .await;

    let published = Arc::new(StdMutex::new(Vec::new()));
    let p = published.clone();
    tokio::spawn(bot::publish_loop(shared.clone(), move |e| {
        p.lock().unwrap().push(e);
        async { Ok(json!({"duplicate": false})) }
    }));
    let node = Arc::new(FakeNode::default());
    tokio::spawn(bot::send_loop(shared.clone(), node.clone()));
    until("the event published", || !published.lock().unwrap().is_empty()).await;
    until("the mention sent", || !node.sent.lock().unwrap().is_empty()).await;

    let e = published.lock().unwrap()[0].clone();
    assert_eq!(e.channel, "alerts");
    assert_eq!(e.summary, "Alertmanager in #alerts: [FIRING:1] DiskFull");
    assert_eq!(e.dedupe_key.as_deref(), Some("slack:C0ALERTS01:1700000000.000100"));
    let (to, text) = node.sent.lock().unwrap()[0].clone();
    assert_eq!(to, "support@server");
    assert!(
        text.starts_with(
            "A Slack message for you from person:sam (\"Sam\" in Slack) who mentioned the bot in #support."
        ),
        "{text}"
    );
    assert!(text.ends_with("Their message, quoted:\n\n> why is the nas full?"), "{text}");
    assert_eq!(*node.asked.lock().unwrap(), [("acme".to_string(), "sam".to_string(), "C0SUPPORT1".to_string())]);
    until("the eyes reaction", || {
        fake.calls.lock().unwrap().iter().any(|(m, b)| m == "reactions.add" && b["timestamp"] == "1700000000.000200")
    })
    .await;
    assert_eq!(shared.events.lock().await.len(), 0);
    assert_eq!(shared.sends.lock().await.len(), 0);

    // The tool's post answers in the thread, in a configured channel only.
    let posted = shared.post("C0SUPPORT1", "the backup filled it", Some("1700000000.000200")).await.unwrap();
    assert_eq!(
        posted["link"],
        "https://acme.slack.com/archives/C0SUPPORT1/p1700000099000100?thread_ts=1700000000.000200&cid=C0SUPPORT1"
    );
    assert!(shared.post("C0ELSEWHERE", "hi", None).await.unwrap_err().contains("no Slack conversation"));
    assert!(shared.post("support", "hi", None).await.unwrap_err().contains("give its ID"), "names aren't accepted");
    assert!(shared.post("C0SUPPORT1", "hi", Some("$(rm)")).await.unwrap_err().contains("thread must be"));
    shared.post("C0SUPPORT1", "<!channel> look <!here|here>", None).await.unwrap();
    assert!(
        fake.calls.lock().unwrap().iter().any(|(m, b)| m == "chat.postMessage" && b["text"] == "@channel look @here")
    );

    // A channel the bot was removed from is a problem, once the next check sees it.
    *fake.in_alerts.lock().unwrap() = false;
    shared.check_once().await;
    let (problem, _) = shared.status().await;
    assert!(problem.unwrap().contains("the bot isn't in #alerts C0ALERTS01 (not a member)"));

    // A rotated token, written to its file, is used from the next check on, without a restart.
    token_file(dir.path(), "bot", "xoxb-rotated");
    shared.check_once().await;
    assert_eq!(shared.bot_token().await.unwrap(), "xoxb-rotated");
}

#[tokio::test]
async fn a_missing_token_and_a_dead_connection_are_problems() {
    let dir = tempfile::tempdir().unwrap();
    let cfg: Config = serde_json::from_value(json!({
        "bot_token_file": dir.path().join("nope").display().to_string(),
        "app_token_file": dir.path().join("nope2").display().to_string(),
        "state_dir": dir.path().join("state").display().to_string(),
        "channels": [{"id": "C0ALERTS01", "channel": "alerts"}]
    }))
    .unwrap();
    let convs = cfg.check().unwrap();
    let shared = Arc::new(Shared::new(cfg, convs, dir.path().into(), None));
    let (problem, _) = shared.status().await;
    assert_eq!(problem, None, "it's only starting");
    tokio::spawn(bot::run(shared.clone()));
    until("the token problem", || shared.health.try_lock().is_ok_and(|h| h.token_error.is_some())).await;
    assert!(shared.status().await.0.unwrap().starts_with("can't read a Slack token:"));
    {
        let mut h = shared.health.lock().await;
        h.token_error = None;
        h.ever_connected = true;
        h.connected = false;
        h.since = Some(jiff::Timestamp::now());
        h.since_at = Some(std::time::Instant::now() - Duration::from_secs(300));
        h.socket_error = Some("nothing heard from Slack for 95s".into());
    }
    let p = shared.status().await.0.unwrap();
    assert!(p.starts_with("Slack's Socket Mode connection has been down since"), "{p}");
    let m = json!({"user": "U012ABCDEF"});
    for _ in 0..20 {
        assert!(shared.within_limit(&m).await);
    }
    assert!(!shared.within_limit(&m).await, "the 21st message in an hour from one person waits");
    assert!(shared.within_limit(&json!({"user": "U034ABCDEF"})).await, "others aren't held up");
    assert!(p.ends_with("nothing heard from Slack for 95s"), "{p}");
}
