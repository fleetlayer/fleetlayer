//! A JSON-RPC 2.0 peer over a pair of byte streams, one message per line, as `docs/protocol.md` section 1 describes.
//! Both sides send requests: [`Peer::request`] and [`Peer::notify`] send; a [`Handler`] answers what arrives.
//!
//! A plugin calls [`serve_stdio`]; the node connects to each plugin's child process with [`connect`].

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use fleetlayer_protocol::rpc::{Kind, Message, RpcError, code};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Mutex, mpsc, oneshot};

pub use fleetlayer_protocol as protocol;

pub mod claude;
pub mod codex_usage;
pub mod keys;
pub mod outage;
pub mod relay;
pub mod say_seal;
pub mod scope;
pub mod terminal_stream;
#[cfg(feature = "testing")]
pub mod testing;

/// Answers what the other side sends. Each request and notification runs in its own task, so a slow one never holds
/// up the rest.
#[async_trait]
pub trait Handler: Send + Sync + 'static {
    async fn request(&self, peer: &Peer, method: &str, params: Value) -> Result<Value, RpcError>;

    /// Notifications have no answer. The default ignores them, as the protocol says unknown ones must be.
    async fn notification(&self, _peer: &Peer, _method: &str, _params: Value) {}

    /// Handle notifications one at a time, in the order they arrive, before the next message is read (an ACP agent's
    /// streamed `session/update`s, whose order is the conversation's). Its `notification` must then return quickly.
    /// By default each is handled in a task of its own.
    fn notifications_in_order(&self) -> bool {
        false
    }
}

type Pending = Arc<Mutex<HashMap<i64, oneshot::Sender<Result<Value, RpcError>>>>>;

/// What waits to be written to the other side, oldest first. Unbounded unless [`Peer::limit_out`] caps it in bytes,
/// as the control plane does for each node: a node that stops reading can't make it grow without end.
struct Out {
    q: std::sync::Mutex<OutQ>,
    ready: tokio::sync::Notify,
}

#[derive(Default)]
struct OutQ {
    /// Each line and whether it may be dropped to make room (a notification of a method `limit_out` names).
    lines: VecDeque<(String, bool)>,
    bytes: usize,
    /// No more senders: the writer finishes what's queued and stops.
    senders_gone: bool,
    /// The writer stopped (the other side is gone): sends fail.
    writer_gone: bool,
    limit: Option<Limit>,
    dropped: u64,
}

struct Limit {
    bytes: usize,
    droppable: &'static [&'static str],
}

/// Held by every clone of a peer: when the last goes, the writer is told no more is coming.
struct Senders(Arc<Out>);

impl Drop for Senders {
    fn drop(&mut self) {
        self.0.q.lock().unwrap_or_else(|e| e.into_inner()).senders_gone = true;
        self.0.ready.notify_one();
    }
}

/// One end of a connection. Cheap to clone; every clone sends on the same connection.
#[derive(Clone)]
pub struct Peer {
    out: Arc<Senders>,
    pending: Pending,
    next_id: Arc<AtomicI64>,
    unanswered: Arc<Unanswered>,
}

/// The requests a peer sent that went unanswered past their timeout, counted, and a wake-up for whoever watches: a
/// request the other side never answers is the first sign it stopped (a laptop that went to sleep), well before a
/// round of pings would say so.
#[derive(Default)]
struct Unanswered {
    count: AtomicU64,
    changed: tokio::sync::Notify,
}

/// How long [`Peer::request`] waits by default.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

impl Peer {
    /// Send a request and wait for its answer, up to [`DEFAULT_TIMEOUT`].
    pub async fn request<P: Serialize, R: DeserializeOwned>(&self, method: &str, params: &P) -> Result<R, RpcError> {
        self.request_within(method, params, DEFAULT_TIMEOUT).await
    }

    pub async fn request_within<P: Serialize, R: DeserializeOwned>(
        &self,
        method: &str,
        params: &P,
        timeout: Duration,
    ) -> Result<R, RpcError> {
        // Far over its cap, the other side isn't reading: refused at once rather than queued behind everything else.
        {
            let q = self.out.0.q.lock().unwrap_or_else(|e| e.into_inner());
            if q.limit.as_ref().is_some_and(|l| q.bytes > l.bytes * 4) {
                return Err(RpcError::new(
                    code::BUSY,
                    format!("{method} wasn't sent: the other side isn't reading what's sent to it"),
                ));
            }
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let params = serde_json::to_value(params).map_err(RpcError::internal)?;
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        if !self.send(&Message::request(id, method, params)) {
            self.pending.lock().await.remove(&id);
            return Err(closed());
        }
        let answer = match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) => Err(closed()),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                self.unanswered.count.fetch_add(1, Ordering::SeqCst);
                self.unanswered.changed.notify_waiters();
                Err(RpcError::new(
                    code::INTERNAL_ERROR,
                    format!("{method} didn't answer within {}s", timeout.as_secs()),
                ))
            }
        }?;
        serde_json::from_value(answer).map_err(|e| RpcError::internal(format!("reading the answer to {method}: {e}")))
    }

    /// Send a notification. False when the connection is gone.
    pub fn notify<P: Serialize>(&self, method: &str, params: &P) -> bool {
        match serde_json::to_value(params) {
            Ok(params) => self.send(&Message::notification(method, params)),
            Err(_) => false,
        }
    }

    /// How many requests sent on this connection went unanswered past their timeout so far.
    pub fn unanswered(&self) -> u64 {
        self.unanswered.count.load(Ordering::SeqCst)
    }

    /// Wait until more than `seen` requests have gone unanswered ([`Peer::unanswered`]): at once if more already have.
    pub async fn unanswered_after(&self, seen: u64) {
        loop {
            let changed = self.unanswered.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self.unanswered() > seen {
                return;
            }
            changed.await;
        }
    }

    pub fn is_closed(&self) -> bool {
        self.out.0.q.lock().unwrap_or_else(|e| e.into_inner()).writer_gone
    }

    /// Cap what waits to be written at `bytes`. When a line wouldn't fit, the oldest waiting notifications of the
    /// `droppable` methods (readings, which the next one replaces) go first, then the new line if it's one of them.
    /// Nothing else is ever dropped: requests, answers and other notifications always queue, so a reader that stops
    /// for good is cut off by its own timeouts, never by losing an event.
    pub fn limit_out(&self, bytes: usize, droppable: &'static [&'static str]) {
        self.out.0.q.lock().unwrap_or_else(|e| e.into_inner()).limit = Some(Limit { bytes, droppable });
    }

    /// How many droppable lines were dropped for want of room so far.
    pub fn dropped_out(&self) -> u64 {
        self.out.0.q.lock().unwrap_or_else(|e| e.into_inner()).dropped
    }

    fn send(&self, m: &Message) -> bool {
        let Ok(line) = serde_json::to_string(m) else { return false };
        let mut q = self.out.0.q.lock().unwrap_or_else(|e| e.into_inner());
        if q.writer_gone {
            return false;
        }
        let droppable = m.id.is_none()
            && q.limit.as_ref().is_some_and(|l| m.method.as_deref().is_some_and(|me| l.droppable.contains(&me)));
        if let Some(max) = q.limit.as_ref().map(|l| l.bytes) {
            while q.bytes + line.len() > max {
                let Some(i) = q.lines.iter().position(|(_, d)| *d) else { break };
                if let Some((gone, _)) = q.lines.remove(i) {
                    q.bytes -= gone.len();
                    q.dropped += 1;
                }
            }
            if droppable && q.bytes + line.len() > max {
                q.dropped += 1;
                return true;
            }
        }
        q.bytes += line.len();
        q.lines.push_back((line, droppable));
        drop(q);
        self.out.0.ready.notify_one();
        true
    }
}

/// The writer's half: the next line to write, waiting for one; None once every sender is gone and nothing's left.
async fn next_line(out: &Out) -> Option<String> {
    loop {
        {
            let mut q = out.q.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((line, _)) = q.lines.pop_front() {
                q.bytes -= line.len();
                return Some(line);
            }
            if q.senders_gone {
                return None;
            }
        }
        out.ready.notified().await;
    }
}

/// Marks the writer gone when it stops, however it stops (an error, or aborted with the connection).
struct WriterGone(Arc<Out>);

impl Drop for WriterGone {
    fn drop(&mut self) {
        let mut q = self.0.q.lock().unwrap_or_else(|e| e.into_inner());
        q.writer_gone = true;
        q.lines.clear();
        q.bytes = 0;
    }
}

fn closed() -> RpcError {
    RpcError::new(code::CLOSED, "the connection closed before an answer came")
}

/// Parse a request's params into `T`, as an invalid-params error when they don't fit.
pub fn params<T: DeserializeOwned>(params: Value) -> Result<T, RpcError> {
    serde_json::from_value(params).map_err(RpcError::invalid_params)
}

/// Serialize an answer.
pub fn answer<T: Serialize>(value: &T) -> Result<Value, RpcError> {
    serde_json::to_value(value).map_err(RpcError::internal)
}

/// Connect a peer over `reader` and `writer`. Returns the peer and a task that ends when the other side closes
/// `reader` (or sends something that isn't a line of UTF-8). Pending requests then fail with [`code::CLOSED`].
pub fn connect<R, W, H>(reader: R, writer: W, handler: Arc<H>) -> (Peer, tokio::task::JoinHandle<()>)
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
    H: Handler,
{
    let out = Arc::new(Out { q: std::sync::Mutex::new(OutQ::default()), ready: tokio::sync::Notify::new() });
    let peer = Peer {
        out: Arc::new(Senders(out.clone())),
        pending: Pending::default(),
        next_id: Arc::new(AtomicI64::new(1)),
        unanswered: Default::default(),
    };

    let mut writer = writer;
    let write_task = tokio::spawn(async move {
        let _gone = WriterGone(out.clone());
        while let Some(line) = next_line(&out).await {
            if writer.write_all(line.as_bytes()).await.is_err()
                || writer.write_all(b"\n").await.is_err()
                || writer.flush().await.is_err()
            {
                break;
            }
        }
    });

    let reader_peer = peer.clone();
    let task = tokio::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if line.trim().is_empty() {
                continue;
            }
            dispatch(&reader_peer, &handler, &line).await;
        }
        // The other side is gone: fail whatever is still waiting, and stop writing.
        for (_, tx) in reader_peer.pending.lock().await.drain() {
            let _ = tx.send(Err(closed()));
        }
        write_task.abort();
    });
    (peer, task)
}

async fn dispatch<H: Handler>(peer: &Peer, handler: &Arc<H>, line: &str) {
    let msg: Message = match serde_json::from_str(line) {
        Ok(m) => m,
        Err(e) => {
            tracing::warn!("not a JSON-RPC message ({e}): {}", truncate(line));
            peer.send(&Message::response(Value::Null, Err(RpcError::new(code::PARSE_ERROR, e.to_string()))));
            return;
        }
    };
    match msg.kind() {
        Kind::Request { id, method } => {
            let (id, method) = (id.clone(), method.to_string());
            let params = msg.params.unwrap_or(Value::Null);
            let (peer, handler) = (peer.clone(), handler.clone());
            tokio::spawn(async move {
                let result = handler.request(&peer, &method, params).await;
                peer.send(&Message::response(id, result));
            });
        }
        Kind::Notification { method } => {
            let method = method.to_string();
            let params = msg.params.unwrap_or(Value::Null);
            if handler.notifications_in_order() {
                handler.notification(peer, &method, params).await;
                return;
            }
            let (peer, handler) = (peer.clone(), handler.clone());
            tokio::spawn(async move { handler.notification(&peer, &method, params).await });
        }
        // A null result reads as absent, so an id with neither result nor error is still an answer (`result: null`).
        Kind::Response { .. } | Kind::Invalid if msg.method.is_none() && msg.id.is_some() => {
            let Some(id) = msg.id.as_ref().and_then(Value::as_i64) else { return };
            if let Some(tx) = peer.pending.lock().await.remove(&id) {
                let _ = tx.send(match msg.error {
                    Some(e) => Err(e),
                    None => Ok(msg.result.unwrap_or(Value::Null)),
                });
            }
        }
        _ => tracing::warn!("an invalid JSON-RPC message: {}", truncate(line)),
    }
}

fn truncate(s: &str) -> &str {
    match s.char_indices().nth(200) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// Connect a peer over message frames rather than a byte stream (a WebSocket's text frames): each frame is one
/// JSON-RPC message. `incoming` yields the frames that arrive; frames to send go to `outgoing`. The peer's task ends
/// when `incoming` closes.
pub fn connect_frames<H: Handler>(
    mut incoming: mpsc::Receiver<String>,
    outgoing: mpsc::Sender<String>,
    handler: Arc<H>,
) -> (Peer, tokio::task::JoinHandle<()>) {
    let (ours, theirs) = tokio::io::duplex(1 << 20);
    let (their_read, mut their_write) = tokio::io::split(theirs);
    // Frames in: one line each. JSON never needs a raw newline (inside strings it's escaped), so any is whitespace.
    let inbound = tokio::spawn(async move {
        while let Some(frame) = incoming.recv().await {
            let line = frame.replace(['\n', '\r'], " ");
            if their_write.write_all(line.as_bytes()).await.is_err() || their_write.write_all(b"\n").await.is_err() {
                break;
            }
        }
        let _ = their_write.shutdown().await;
    });
    // Lines out: one frame each.
    tokio::spawn(async move {
        let mut lines = BufReader::new(their_read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if outgoing.send(line).await.is_err() {
                break;
            }
        }
        inbound.abort();
    });
    let (r, w) = tokio::io::split(ours);
    connect(r, w, handler)
}

/// Serve a plugin on stdin and stdout until the node closes stdin. Log to stderr, never stdout.
pub async fn serve_stdio<H: Handler>(handler: Arc<H>) {
    let (_peer, task) = connect(tokio::io::stdin(), tokio::io::stdout(), handler);
    let _ = task.await;
}

/// Tell the node a session's details changed (`session/update` with a session-info update): what session-manager
/// plugins send when an agent's status, or its title, changes.
pub fn session_updated(
    peer: &Peer,
    session_id: &str,
    meta: &fleetlayer_protocol::ext::SessionMeta,
    title: Option<String>,
) {
    use fleetlayer_protocol::acp::{self, SessionInfoTag, SessionInfoUpdate, SessionNotification, SessionUpdate};
    use fleetlayer_protocol::ext::{self, meta_key};
    let n = SessionNotification {
        session_id: session_id.into(),
        update: SessionUpdate::Info(SessionInfoUpdate {
            session_update: SessionInfoTag::SessionInfoUpdate,
            title,
            updated_at: Some(jiff::Timestamp::now()),
            meta: Some(ext::meta_with(meta_key::SESSION, meta)),
        }),
    };
    peer.notify(acp::method::SESSION_UPDATE, &n);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Echo;

    #[async_trait]
    impl Handler for Echo {
        async fn request(&self, peer: &Peer, method: &str, params: Value) -> Result<Value, RpcError> {
            match method {
                "echo" => Ok(params),
                "null" => Ok(Value::Null),
                // Asks the other side something before answering: requests go both ways at once.
                "ask_back" => peer.request::<_, Value>("echo", &json!({"back": true})).await,
                "slow" => {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    Ok(json!("slow"))
                }
                _ => Err(RpcError::method_not_found(method)),
            }
        }
    }

    fn pair() -> (Peer, Peer) {
        let (a, b) = tokio::io::duplex(1 << 16);
        let (ar, aw) = tokio::io::split(a);
        let (br, bw) = tokio::io::split(b);
        let (pa, _) = connect(ar, aw, Arc::new(Echo));
        let (pb, _) = connect(br, bw, Arc::new(Echo));
        (pa, pb)
    }

    #[tokio::test]
    async fn requests_go_both_ways_and_errors_come_back() {
        let (a, _b) = pair();
        let v: Value = a.request("echo", &json!({"x": 1})).await.unwrap();
        assert_eq!(v, json!({"x": 1}));
        let v: Value = a.request("ask_back", &json!({})).await.unwrap();
        assert_eq!(v, json!({"back": true}));
        let v: Value = a.request("null", &json!({})).await.unwrap();
        assert_eq!(v, Value::Null);
        let e = a.request::<_, Value>("nope", &json!({})).await.unwrap_err();
        assert_eq!(e.code, code::METHOD_NOT_FOUND);
    }

    #[tokio::test]
    async fn a_slow_request_doesnt_hold_up_a_fast_one() {
        let (a, _b) = pair();
        let (empty, one) = (json!({}), json!(1));
        let slow = a.request::<_, Value>("slow", &empty);
        let fast = a.request::<_, Value>("echo", &one);
        let (slow, fast) = tokio::join!(slow, fast);
        assert_eq!((slow.unwrap(), fast.unwrap()), (json!("slow"), json!(1)));
    }

    #[tokio::test]
    async fn a_closed_connection_fails_pending_requests() {
        let (a, b) = pair();
        let waiting = tokio::spawn({
            let a = a.clone();
            async move { a.request::<_, Value>("slow", &json!({})).await }
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        drop(b);
        // b's tasks still hold its streams until they notice; closing ends both directions eventually.
        let r = tokio::time::timeout(Duration::from_secs(2), waiting).await.unwrap().unwrap();
        // Either the slow answer arrived before b's side closed, or the request failed as closed.
        if let Err(e) = r {
            assert_eq!(e.code, code::CLOSED);
        }
    }

    #[tokio::test]
    async fn peers_talk_over_frames() {
        let (a_out, b_in) = mpsc::channel(16);
        let (b_out, a_in) = mpsc::channel(16);
        let (a, _) = connect_frames(a_in, a_out, Arc::new(Echo));
        let (_b, _) = connect_frames(b_in, b_out, Arc::new(Echo));
        let v: Value = a.request("echo", &json!({"text": "two\nlines"})).await.unwrap();
        assert_eq!(v, json!({"text": "two\nlines"}));
        let v: Value = a.request("ask_back", &json!({})).await.unwrap();
        assert_eq!(v, json!({"back": true}));
    }

    #[tokio::test]
    async fn a_timeout_is_reported() {
        let (a, _b) = pair();
        let e = a.request_within::<_, Value>("slow", &json!({}), Duration::from_millis(20)).await.unwrap_err();
        assert!(e.message.contains("didn't answer"), "{e}");
    }

    /// A request that goes unanswered wakes whoever watches for one (the control plane, which then pings the node
    /// at once); an answered one doesn't.
    #[tokio::test]
    async fn an_unanswered_request_wakes_its_watcher() {
        let (a, _b) = pair();
        let seen = a.unanswered();
        let watching = tokio::spawn({
            let a = a.clone();
            async move { a.unanswered_after(seen).await }
        });
        let _: Value = a.request("echo", &json!({})).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!watching.is_finished(), "an answered request isn't one");
        let _ = a.request_within::<_, Value>("slow", &json!({}), Duration::from_millis(20)).await.unwrap_err();
        tokio::time::timeout(Duration::from_secs(2), watching).await.unwrap().unwrap();
        assert_eq!(a.unanswered(), seen + 1);
        // One that already happened is seen at once.
        tokio::time::timeout(Duration::from_secs(2), a.unanswered_after(seen)).await.unwrap();
    }

    /// sc-8996: a reader that never reads can't make the queue grow past its cap with readings: the oldest go first,
    /// and nothing else is dropped.
    #[tokio::test]
    async fn a_capped_queue_drops_the_oldest_readings_and_nothing_else() {
        let (ours, _theirs_never_read) = tokio::io::duplex(64);
        let (r, w) = tokio::io::split(ours);
        let (peer, _task) = connect(r, w, Arc::new(Echo));
        peer.limit_out(2000, &["reading"]);
        let pad = "x".repeat(100);
        for i in 0..100 {
            peer.notify("reading", &json!({"n": i, "pad": pad}));
        }
        peer.notify("event", &json!({"keep": true}));
        for i in 100..120 {
            peer.notify("reading", &json!({"n": i, "pad": pad}));
        }
        {
            let q = peer.out.0.q.lock().unwrap();
            assert!(q.bytes <= 2000 + 200, "capped: {}", q.bytes);
            assert!(peer_dropped(&q) > 80, "readings dropped: {}", q.dropped);
            assert!(q.lines.iter().any(|(l, _)| l.contains("\"keep\"")), "the event stays");
            let newest = q.lines.iter().rev().find(|(l, _)| l.contains("reading")).map(|(l, _)| l.clone()).unwrap();
            assert!(newest.contains("\"n\":119"), "the newest readings are the ones kept: {newest}");
        }
        // Far over the cap (events and answers queue past it), a request is refused at once as busy.
        for i in 0..80 {
            peer.notify("event", &json!({"n": i, "pad": pad}));
        }
        let e = peer.request::<_, Value>("echo", &json!({})).await.unwrap_err();
        assert_eq!(e.code, code::BUSY, "{}", e.message);
        // Without a cap nothing is dropped.
        let (ours, _x) = tokio::io::duplex(64);
        let (r, w) = tokio::io::split(ours);
        let (open, _t) = connect(r, w, Arc::new(Echo));
        for i in 0..100 {
            open.notify("reading", &json!({"n": i, "pad": pad}));
        }
        assert_eq!(open.dropped_out(), 0);
    }

    fn peer_dropped(q: &OutQ) -> u64 {
        q.dropped
    }
}
