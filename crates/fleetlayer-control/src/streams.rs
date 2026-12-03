//! Streams to tools shared by nodes: the control plane joins two WebSockets, one from the caller's node (`use`) and
//! one from the node that runs the tool (`serve`), and copies frames between them. It reads nothing in them. Each
//! stream is opened once, by the two nodes it was made for, within 30 seconds, and logged in `tool_connections`.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use futures::{SinkExt, StreamExt};
use tokio::sync::{Mutex, oneshot};

use crate::App;
use crate::db::{self, now_ms};

const PAIR_WITHIN: Duration = Duration::from_secs(30);

struct Pending {
    tenant: String,
    use_node: String,
    serve_node: String,
    /// When it's closed whatever happens (milliseconds since the epoch): a sensitive tool's approval for a while ends
    /// its connections when it does (sc-9039).
    until: Option<i64>,
    /// The first side to arrive waits here for the other's socket.
    waiting: Option<(Side, oneshot::Sender<WebSocket>)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Use,
    Serve,
}

#[derive(Default)]
pub struct Streams {
    pending: Mutex<HashMap<String, Pending>>,
}

impl Streams {
    /// Make a stream for `use_node` to reach a tool on `serve_node`, and log it.
    pub async fn create(
        &self,
        db: &db::Db,
        tenant: &str,
        tool: &str,
        use_node: &str,
        serve_node: &str,
        caller: &str,
    ) -> anyhow::Result<String> {
        let id = db::new_secret();
        sqlx::query(
            "INSERT INTO tool_connections (tenant, stream_id, tool, server_node, caller, opened_at) VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(tenant)
        .bind(&id)
        .bind(tool)
        .bind(serve_node)
        .bind(caller)
        .bind(now_ms())
        .execute(db)
        .await?;
        self.pending.lock().await.insert(
            id.clone(),
            Pending {
                tenant: tenant.into(),
                use_node: use_node.into(),
                serve_node: serve_node.into(),
                until: None,
                waiting: None,
            },
        );
        Ok(id)
    }

    /// Close stream `id` at `at` (milliseconds since the epoch), however busy it is: set before either node connects.
    pub async fn end_at(&self, id: &str, at: i64) {
        if let Some(p) = self.pending.lock().await.get_mut(id) {
            p.until = Some(at);
        }
    }

    pub async fn forget(&self, id: &str) {
        self.pending.lock().await.remove(id);
    }
}

#[derive(serde::Deserialize)]
pub struct SideQuery {
    side: Side,
}

pub async fn upgrade(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Query(q): Query<SideQuery>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let Some(token) =
        headers.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "))
    else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let Ok(Some((tenant, node))) = db::node_for_token(&app.db, token).await else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    {
        let pending = app.streams.pending.lock().await;
        let Some(p) = pending.get(&id) else { return (StatusCode::NOT_FOUND, "no such stream").into_response() };
        let expected = match q.side {
            Side::Use => &p.use_node,
            Side::Serve => &p.serve_node,
        };
        if p.tenant != tenant || *expected != node {
            return (StatusCode::FORBIDDEN, "this stream isn't for this node").into_response();
        }
    }
    ws.on_upgrade(move |socket| join(app, id, q.side, socket))
}

async fn join(app: Arc<App>, id: String, side: Side, socket: WebSocket) {
    let mut pending = app.streams.pending.lock().await;
    let Some(p) = pending.get_mut(&id) else { return };
    match p.waiting.take() {
        Some((other, tx)) if other != side => {
            // The other side is waiting: hand it this socket and let it run the copy.
            pending.remove(&id);
            drop(pending);
            let _ = tx.send(socket);
        }
        Some(w) => {
            // The same side twice: keep the first.
            p.waiting = Some(w);
        }
        None => {
            let (tx, rx) = oneshot::channel();
            p.waiting = Some((side, tx));
            let until = p.until.map(|at| {
                tokio::time::Instant::now() + Duration::from_millis(u64::try_from(at - now_ms()).unwrap_or(0))
            });
            drop(pending);
            let other = match tokio::time::timeout(PAIR_WITHIN, rx).await {
                Ok(Ok(s)) => s,
                _ => {
                    app.streams.forget(&id).await;
                    finish(&app, &id, 0, 0, "the other side never connected").await;
                    return;
                }
            };
            let (use_ws, serve_ws) = match side {
                Side::Use => (socket, other),
                Side::Serve => (other, socket),
            };
            let (to_tool, from_tool, why) = copy(use_ws, serve_ws, app.links.closing(), until).await;
            finish(&app, &id, to_tool, from_tool, why).await;
        }
    }
}

/// A leg with nothing received for this long is dead: nodes ping every 30 seconds, and a half-open connection (a node
/// that restarted or went to sleep without closing) would otherwise hold the other leg open forever.
const IDLE: Duration = Duration::from_secs(90);

/// Copy frames both ways, unchanged (an empty binary frame is a node's end-of-input marker, passed on like any other).
/// When either leg closes, errors or goes quiet for `IDLE`, the other leg is closed at once; the copy ends when both
/// directions have ended, or 30 seconds after the first. Returns the bytes each way and why it ended. When the control
/// plane shuts down (`closing`), both sides get a "restarting" close frame.
async fn copy(
    use_ws: WebSocket,
    serve_ws: WebSocket,
    closing: tokio::sync::watch::Receiver<bool>,
    until: Option<tokio::time::Instant>,
) -> (i64, i64, &'static str) {
    let (use_tx, use_rx) = use_ws.split();
    let (serve_tx, serve_rx) = serve_ws.split();
    relay(use_tx, use_rx, serve_tx, serve_rx, closing, until).await
}

/// Until `until`, or for ever without one.
async fn until_deadline(until: Option<tokio::time::Instant>) {
    match until {
        Some(t) => tokio::time::sleep_until(t).await,
        None => std::future::pending().await,
    }
}

/// The close frame both legs get when the approval the stream was opened under ends: 4003, so the caller's node opens
/// a new stream, which is decided (and asked) afresh.
pub fn approval_ended() -> Message {
    Message::Close(Some(axum::extract::ws::CloseFrame {
        code: 4003,
        reason: "the approval for this sensitive tool ended: ask again".into(),
    }))
}

/// Why a stream ended when its deadline passed.
pub const APPROVAL_ENDED: &str = "its approval ended";

async fn relay<UT, UR, ST, SR, E>(
    mut use_tx: UT,
    mut use_rx: UR,
    mut serve_tx: ST,
    mut serve_rx: SR,
    closing: tokio::sync::watch::Receiver<bool>,
    until: Option<tokio::time::Instant>,
) -> (i64, i64, &'static str)
where
    UT: futures::Sink<Message> + Unpin,
    ST: futures::Sink<Message> + Unpin,
    UR: futures::Stream<Item = Result<Message, E>> + Unpin,
    SR: futures::Stream<Item = Result<Message, E>> + Unpin,
{
    let to_tool = Arc::new(AtomicI64::new(0));
    let from_tool = Arc::new(AtomicI64::new(0));
    let up = {
        let n = to_tool.clone();
        let mut closing = closing.clone();
        async move {
            loop {
                let m = tokio::select! {
                    m = tokio::time::timeout(IDLE, use_rx.next()) => m,
                    _ = crate::link::until_closing(&mut closing) => {
                        let _ = serve_tx.send(crate::link::restarting()).await;
                        break;
                    }
                    _ = until_deadline(until) => {
                        let _ = serve_tx.send(approval_ended()).await;
                        break;
                    }
                };
                // Nothing for IDLE, an error or the end: close the other leg (below).
                let Ok(Some(Ok(m))) = m else { break };
                if matches!(m, Message::Close(_)) {
                    break;
                }
                n.fetch_add(len(&m), Ordering::Relaxed);
                if serve_tx.send(m).await.is_err() {
                    break;
                }
            }
            let _ = serve_tx.close().await;
        }
    };
    let down = {
        let n = from_tool.clone();
        let mut closing = closing.clone();
        async move {
            loop {
                let m = tokio::select! {
                    m = tokio::time::timeout(IDLE, serve_rx.next()) => m,
                    _ = crate::link::until_closing(&mut closing) => {
                        let _ = use_tx.send(crate::link::restarting()).await;
                        break;
                    }
                    _ = until_deadline(until) => {
                        let _ = use_tx.send(approval_ended()).await;
                        break;
                    }
                };
                // Nothing for IDLE, an error or the end: close the other leg (below).
                let Ok(Some(Ok(m))) = m else { break };
                if matches!(m, Message::Close(_)) {
                    break;
                }
                n.fetch_add(len(&m), Ordering::Relaxed);
                if use_tx.send(m).await.is_err() {
                    break;
                }
            }
            let _ = use_tx.close().await;
        }
    };
    tokio::pin!(up, down);
    let why = tokio::select! {
        _ = &mut up => {
            let _ = tokio::time::timeout(Duration::from_secs(30), &mut down).await;
            "the caller closed"
        }
        _ = &mut down => {
            let _ = tokio::time::timeout(Duration::from_secs(30), &mut up).await;
            "the tool closed"
        }
    };
    let why = if until.is_some_and(|t| tokio::time::Instant::now() >= t) { APPROVAL_ENDED } else { why };
    (to_tool.load(Ordering::Relaxed), from_tool.load(Ordering::Relaxed), why)
}

fn len(m: &Message) -> i64 {
    match m {
        Message::Binary(b) => b.len() as i64,
        Message::Text(t) => t.len() as i64,
        _ => 0,
    }
}

pub async fn finish(app: &App, id: &str, to_tool: i64, from_tool: i64, outcome: &str) {
    tracing::info!(stream = %&id[..8], to_tool, from_tool, outcome, "tool stream ended");
    let _ = sqlx::query(
        "UPDATE tool_connections SET closed_at = ?, bytes_to_tool = ?, bytes_from_tool = ?, outcome = ? WHERE stream_id = ?",
    )
    .bind(now_ms())
    .bind(to_tool)
    .bind(from_tool)
    .bind(outcome)
    .bind(id)
    .execute(&app.db)
    .await;
}

/// The latest tool connections, for `fleetlayer-control tools`.
pub async fn recent(db: &db::Db, tenant: &str, limit: i64) -> anyhow::Result<Vec<serde_json::Value>> {
    use sqlx::Row;
    let rows = sqlx::query(
        "SELECT tool, server_node, caller, opened_at, closed_at, bytes_to_tool, bytes_from_tool, outcome
         FROM tool_connections WHERE tenant = ? ORDER BY opened_at DESC LIMIT ?",
    )
    .bind(tenant)
    .bind(limit)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            serde_json::json!({
                "tool": r.get::<String, _>(0), "node": r.get::<String, _>(1), "caller": r.get::<String, _>(2),
                "openedAt": r.get::<i64, _>(3), "closedAt": r.get::<Option<i64>, _>(4),
                "bytesToTool": r.get::<i64, _>(5), "bytesFromTool": r.get::<i64, _>(6),
                "outcome": r.get::<Option<String>, _>(7),
            })
        })
        .collect())
}

#[cfg(test)]
mod relay_tests {
    use super::*;
    use futures::channel::mpsc;

    type Rx = futures::stream::Map<mpsc::UnboundedReceiver<Message>, fn(Message) -> Result<Message, ()>>;

    /// One leg: what the relay reads from (fed by the returned sender) and writes to (read from the returned receiver).
    fn leg() -> (mpsc::UnboundedSender<Message>, Rx, mpsc::UnboundedSender<Message>, mpsc::UnboundedReceiver<Message>) {
        let (feed, rx) = mpsc::unbounded::<Message>();
        let (tx, out) = mpsc::unbounded::<Message>();
        (feed, rx.map(Ok as fn(Message) -> Result<Message, ()>), tx, out)
    }

    #[tokio::test(start_paused = true)]
    async fn a_leg_that_closes_closes_the_other_at_once() {
        let (use_feed, use_rx, use_tx, _use_out) = leg();
        let (_serve_feed, serve_rx, serve_tx, mut serve_out) = leg();
        let (_closing_tx, closing) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(relay(use_tx, use_rx, serve_tx, serve_rx, closing, None));
        use_feed.unbounded_send(Message::Binary(b"hi".to_vec().into())).unwrap();
        assert!(matches!(serve_out.next().await, Some(Message::Binary(_))));
        drop(use_feed); // the caller's node went away
        let started = tokio::time::Instant::now();
        assert!(serve_out.next().await.is_none(), "the tool's leg is closed");
        assert!(started.elapsed() < Duration::from_secs(1));
        let (_, _, why) = task.await.unwrap();
        assert_eq!(why, "the caller closed");
    }

    #[tokio::test(start_paused = true)]
    async fn shutting_down_tells_both_legs_it_is_restarting() {
        let (_use_feed, use_rx, use_tx, mut use_out) = leg();
        let (_serve_feed, serve_rx, serve_tx, mut serve_out) = leg();
        let (closing_tx, closing) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(relay(use_tx, use_rx, serve_tx, serve_rx, closing, None));
        tokio::task::yield_now().await;
        closing_tx.send(true).unwrap();
        assert!(matches!(serve_out.next().await, Some(Message::Close(_))));
        assert!(matches!(use_out.next().await, Some(Message::Close(_))));
        task.await.unwrap();
    }

    /// An attached terminal of an idle agent: no data for minutes, only the nodes' 30-second pings on each leg.
    #[tokio::test(start_paused = true)]
    async fn pings_alone_keep_a_quiet_stream_open() {
        let (use_feed, use_rx, use_tx, _use_out) = leg();
        let (serve_feed, serve_rx, serve_tx, mut serve_out) = leg();
        let (_closing_tx, closing) = tokio::sync::watch::channel(false);
        let _task = tokio::spawn(relay(use_tx, use_rx, serve_tx, serve_rx, closing, None));
        for _ in 0..5 {
            tokio::time::sleep(Duration::from_secs(30)).await;
            use_feed.unbounded_send(Message::Ping(Vec::new().into())).unwrap();
            serve_feed.unbounded_send(Message::Ping(Vec::new().into())).unwrap();
            assert!(matches!(serve_out.next().await, Some(Message::Ping(_))), "still relaying");
        }
    }

    /// A sensitive tool's approval for a while closes the stream when it ends, busy or not, telling both legs why
    /// (sc-9039).
    #[tokio::test(start_paused = true)]
    async fn a_stream_closes_when_its_approval_ends() {
        let (use_feed, use_rx, use_tx, mut use_out) = leg();
        let (_serve_feed, serve_rx, serve_tx, mut serve_out) = leg();
        let (_closing_tx, closing) = tokio::sync::watch::channel(false);
        let until = tokio::time::Instant::now() + Duration::from_secs(60);
        let task = tokio::spawn(relay(use_tx, use_rx, serve_tx, serve_rx, closing, Some(until)));
        for _ in 0..5 {
            tokio::time::sleep(Duration::from_secs(10)).await;
            use_feed.unbounded_send(Message::Binary(b"x".to_vec().into())).unwrap();
            assert!(matches!(serve_out.next().await, Some(Message::Binary(_))), "in use before it ends");
        }
        let ended = |m: Option<Message>| matches!(m, Some(Message::Close(Some(f))) if f.code == 4003);
        assert!(ended(serve_out.next().await));
        assert!(ended(use_out.next().await));
        let (_, _, why) = task.await.unwrap();
        assert_eq!(why, APPROVAL_ENDED);
        assert!(tokio::time::Instant::now() >= until);
    }

    #[tokio::test(start_paused = true)]
    async fn a_leg_that_goes_quiet_is_closed_with_the_other() {
        let (_use_feed, use_rx, use_tx, mut use_out) = leg();
        let (_serve_feed, serve_rx, serve_tx, mut serve_out) = leg();
        let (_closing_tx, closing) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(relay(use_tx, use_rx, serve_tx, serve_rx, closing, None));
        // Neither leg sends anything (half-open connections): after IDLE both are closed.
        let started = tokio::time::Instant::now();
        assert!(serve_out.next().await.is_none());
        assert!(use_out.next().await.is_none());
        assert!(started.elapsed() >= IDLE && started.elapsed() < IDLE + Duration::from_secs(1));
        task.await.unwrap();
    }
}
