//! Shared tools through the door (sc-8177), end to end: the plane opens a stream as the outside agent, a node joins it
//! over a real WebSocket as a tool would, and the door speaks MCP across it.

use async_trait::async_trait;
use fleetlayer_plugin::{Handler, Peer};
use fleetlayer_protocol::rpc::RpcError;
use futures::{SinkExt, StreamExt};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message as WsMessage;

use super::*;
use crate::link::NodeConn;

const T: &str = "default";

/// A node sharing `arr`: asked to serve a stream, it joins it at `url` with `token` and answers as an MCP server,
/// with a notification and a request of its own first, and its answer split across frames.
struct ArrNode {
    url: String,
    token: String,
}

#[async_trait]
impl Handler for ArrNode {
    async fn request(&self, _peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
        assert_eq!(method, l::method::TOOL_SERVE);
        assert_eq!(p["caller"], "kiwi@muse", "the stream is the agent's: {p}");
        if p["tool"] != "arr" {
            return Err(RpcError::not_here("server shares no tool called that"));
        }
        let mut req =
            format!("{}/v1/stream/{}?side=serve", self.url.replace("http", "ws"), p["streamId"].as_str().unwrap())
                .into_client_request()
                .unwrap();
        req.headers_mut().insert("authorization", format!("Bearer {}", self.token).parse().unwrap());
        let (ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
        tokio::spawn(serve_arr(ws));
        Ok(json!({}))
    }
}

use tokio_tungstenite::tungstenite::client::IntoClientRequest;

async fn serve_arr(ws: tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>) {
    let (mut tx, mut rx) = ws.split();
    let mut buf = Vec::new();
    while let Some(Ok(m)) = rx.next().await {
        let WsMessage::Binary(b) = m else { continue };
        if b.is_empty() {
            break;
        }
        buf.extend_from_slice(&b);
        while let Some(at) = buf.iter().position(|c| *c == b'\n') {
            let line: Vec<u8> = buf.drain(..=at).collect();
            let m: Value = serde_json::from_slice(&line).unwrap();
            let out = match m["method"].as_str() {
                Some("initialize") => vec![json!({"jsonrpc": "2.0", "id": m["id"], "result": {
                    "protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "arr"}}})],
                Some("tools/list") => vec![json!({"jsonrpc": "2.0", "id": m["id"], "result": {
                    "tools": [{"name": "files", "inputSchema": {"type": "object"}}]}})],
                Some("tools/call") => vec![
                    json!({"jsonrpc": "2.0", "method": "notifications/message", "params": {"level": "info"}}),
                    json!({"jsonrpc": "2.0", "id": 99, "method": "roots/list"}),
                    json!({"jsonrpc": "2.0", "id": m["id"], "result": {
                        "content": [{"type": "text", "text": format!("files of {}", m["params"]["arguments"]["title"])}],
                        "isError": false}}),
                ],
                _ => vec![],
            };
            for v in out {
                // Split in two frames, so the door has to put a line back together.
                let text = format!("{v}\n").into_bytes();
                let (a, b) = text.split_at(text.len() / 2);
                tx.send(WsMessage::Binary(a.to_vec().into())).await.unwrap();
                tx.send(WsMessage::Binary(b.to_vec().into())).await.unwrap();
            }
        }
    }
}

struct Nothing;
#[async_trait]
impl Handler for Nothing {
    async fn request(&self, _peer: &Peer, method: &str, _p: Value) -> Result<Value, RpcError> {
        Err(RpcError::method_not_found(method))
    }
}

/// The plane with its stream route on a free port, `server` linked and sharing `arr` to `allow`, and Kiwi.
async fn fleet(allow: &[&str]) -> (Arc<App>, OutsideAgent) {
    let app = Arc::new(App {
        db: crate::db::open_memory().await.unwrap(),
        links: Default::default(),
        hook_limits: Default::default(),
        admin_token_hash: Default::default(),
        streams: Default::default(),
        authz: Default::default(),
        audit: crate::audit::Audit::new(None),
    });
    let token = crate::db::enrol(&app.db, T, "server").await.unwrap();
    crate::people::agent_admit(&app.db, T, "*@server", "admin").await.unwrap();
    crate::people::person_add(&app.db, T, "masha", Some("Masha"), "admin").await.unwrap();
    let (kiwi, _) = crate::outside_agents::add(&app.db, T, "kiwi@muse", "person:masha", None, "admin").await.unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let r = axum::Router::new()
        .route("/v1/stream/{id}", axum::routing::get(crate::streams::upgrade))
        .with_state(app.clone());
    tokio::spawn(async move { axum::serve(l, r).await.unwrap() });
    let (a_tx, a_rx) = mpsc::channel(16);
    let (b_tx, b_rx) = mpsc::channel(16);
    let (control_side, _) = fleetlayer_plugin::connect_frames(a_rx, b_tx, Arc::new(Nothing));
    let (_node_side, _) = fleetlayer_plugin::connect_frames(b_rx, a_tx, Arc::new(ArrNode { url, token }));
    app.links.nodes.lock().await.insert((T.into(), "server".into()), NodeConn { peer: control_side, conn: 0 });
    let arr = l::ToolInfo {
        name: "arr".into(),
        description: Some("Radarr and Sonarr".into()),
        allow: allow.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    };
    app.links.tools.lock().await.insert((T.into(), "server".into()), vec![arr]);
    (app, kiwi)
}

async fn count(app: &App, sql: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string())).fetch_one(&app.db).await.unwrap()
}

/// An outside agent lists the shared tools it may use and calls one through a stream the plane opens as it: logged
/// under its address, and closed when the call is answered.
#[tokio::test]
async fn an_outside_agent_calls_a_shared_tool_through_the_door() {
    let (app, kiwi) = fleet(&["*@mashas-agents", "kiwi@muse"]).await;
    crate::authz::store(
        &app.db,
        T,
        "version: 2\ndefault: deny\nask: []\nallow:\n  - { who: kiwi@muse, can: use_tool, to: \"tool:arr@server\" }\n",
    )
    .await
    .unwrap();
    let list = list(&app, &kiwi).await;
    assert_eq!(list, vec![json!({"tool": "arr@server", "about": "Radarr and Sonarr"})]);

    let tools = request(&app, &kiwi, "arr@server", "tools/list", json!({})).await.unwrap();
    assert_eq!(tools["tools"][0]["name"], "files");
    let params = json!({"name": "files", "arguments": {"title": "Dune"}});
    let answer = request(&app, &kiwi, "arr@server", "tools/call", params).await.unwrap();
    assert_eq!(answer["content"][0]["text"], "files of \"Dune\"");
    assert_eq!(
        count(&app, "SELECT COUNT(*) FROM tool_connections WHERE caller = 'kiwi@muse' AND tool = 'arr'").await,
        2,
        "each request is a stream of its own, under the agent's address"
    );
}

/// A tool the agent may not use reads the same whether it exists or not: the node's own allow list leaves it out, the
/// policy doesn't let it, or there's no such tool. Each is audited, and nothing reaches the node.
#[tokio::test]
async fn a_tool_it_may_not_use_reads_the_same_whether_it_exists_or_not() {
    let (app, kiwi) = fleet(&["*@mashas-agents"]).await;
    crate::authz::store(&app.db, T, "version: 2\ndefault: allow\nask: []\n").await.unwrap();
    assert!(list(&app, &kiwi).await.is_empty(), "the node's allow list leaves it out");
    for tool in ["arr@server", "nothing@server", "arr@elsewhere"] {
        let e = request(&app, &kiwi, tool, "tools/list", json!({})).await.unwrap_err();
        assert_eq!(e, cannot_use(tool));
    }
    let (app, kiwi) = fleet(&["kiwi@muse"]).await;
    crate::authz::store(&app.db, T, "version: 2\ndefault: allow\nask: []\n").await.unwrap();
    app.links.tools.lock().await.get_mut(&(T.into(), "server".into())).unwrap()[0].sensitive = true;
    assert!(list(&app, &kiwi).await.is_empty(), "a sensitive tool is never offered");
    let e = request(&app, &kiwi, "arr@server", "tools/list", json!({})).await.unwrap_err();
    assert_eq!(e, cannot_use("arr@server"));
    app.links.tools.lock().await.get_mut(&(T.into(), "server".into())).unwrap()[0].sensitive = false;
    crate::authz::store(&app.db, T, "version: 2\ndefault: deny\nask: []\n").await.unwrap();
    assert!(list(&app, &kiwi).await.is_empty(), "the policy leaves it out");
    let e = request(&app, &kiwi, "arr@server", "tools/list", json!({})).await.unwrap_err();
    assert_eq!(e, cannot_use("arr@server"));
    assert_eq!(count(&app, "SELECT COUNT(*) FROM tool_connections").await, 0);
    assert!(
        count(&app, "SELECT COUNT(*) FROM audit_log WHERE subject = 'kiwi@muse' AND decision = 'denied'").await >= 1
    );
}
