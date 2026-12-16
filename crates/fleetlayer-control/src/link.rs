//! Nodes' links: one WebSocket per node at `/v1/link`, authenticated by the node's token, carrying JSON-RPC both ways
//! (`docs/link.md`). The control plane keeps each connected node's peer, so messages and events can be delivered to
//! sessions on it.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use fleetlayer_plugin::{Handler, Peer, answer, params};
use fleetlayer_protocol::ext::{self, Event};
use fleetlayer_protocol::link::{self as l, Hello, SendRequest, SessionGone, SessionPush, SessionsPush, Welcome};
use fleetlayer_protocol::rpc::RpcError;
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::{Mutex, mpsc};

use crate::App;
use crate::db::{self, Subscription};

/// How often the control plane pings each linked node, and how long it waits for an answer. A node that misses
/// [`MISSED_PINGS`] running is gone (a laptop that went to sleep stops answering without closing its link): shown offline
/// within a minute, rather than taking sends that can only time out.
const PING_EVERY: Duration = Duration::from_secs(15);
const PING_WAIT: Duration = Duration::from_secs(10);
/// How often a linked node's "last seen" is written: whether it's linked now comes from the link itself.
const LAST_SEEN_EVERY: Duration = Duration::from_secs(300);
/// The most that may wait to be sent to one node, in bytes, before its readings are dropped (oldest first).
const OUT_LIMIT: usize = 16 << 20;
const MISSED_PINGS: u32 = 2;
/// How many pings running a linked node's token may go unchecked (a database error) before its link closes.
const UNCHECKED_PINGS: u32 = 3;
/// How long a new link has to say a hello the control plane welcomes before it's closed (sc-10343).
const HELLO_WAIT: Duration = Duration::from_secs(10);
/// How many of a node's links may wait for their hello at once (sc-10343): each holds a socket and its tasks for up
/// to `HELLO_WAIT`, and a node opens one at a time.
const WAITING_LINKS: usize = 4;

pub struct NodeConn {
    pub peer: Peer,
    pub conn: u64,
}

/// Why a node link's pinger ended it.
enum Ended {
    /// The token it counts as is no longer the node's.
    Withdrawn,
    /// Its token couldn't be checked several pings running: it fails closed.
    Unchecked,
    /// The node stopped answering pings.
    Silent,
    /// A request to it went unanswered, and so did the ping sent at once after it.
    Unanswered,
}

/// Each live link's connection number, and what closes it.
type Kick = Vec<(u64, Arc<tokio::sync::Notify>)>;

#[derive(Default)]
pub struct Links {
    pub nodes: Mutex<HashMap<(String, String), NodeConn>>,
    /// The (tenant, channel) pairs with a subscription that stopped (`route::lapses`), read once from the database:
    /// None until then. Events on any other channel skip looking.
    pub lapsed_channels: std::sync::Mutex<Option<std::collections::HashSet<(String, String)>>>,
    /// The links to connected fleets (federation), by peer plane ID (`peer_link`).
    pub peers: crate::peer_link::Registry,
    /// The reading kinds each linked node subscribed to.
    pub reading_kinds: Mutex<HashMap<(String, String), Vec<String>>>,
    /// Which node hosts each pages space, by (tenant, space), from `link/pages_spaces`. Kept when the node unlinks, so
    /// a push can say the space's node is offline.
    pub pages: Mutex<HashMap<(String, String), String>>,
    /// What each node shares, by (tenant, node), from `link/tools`, for `fleetlayer me`. Kept when the node unlinks,
    /// so its tools show as offline; rebuilt as nodes link.
    pub tools: Mutex<HashMap<(String, String), Vec<l::ToolInfo>>>,
    /// The commands each node shares, by (tenant, node), from the same `link/tools` (`fleetlayer commands`).
    pub commands: Mutex<HashMap<(String, String), Vec<l::CommandInfo>>>,
    /// Each node's harnesses (from its tools announcement), for `me`'s list of where a session may start.
    pub harnesses: Mutex<HashMap<(String, String), Vec<l::HarnessInfo>>>,
    /// Each node's presets (`presets:` in its node.yaml, from the same announcement), for New Session.
    pub presets: Mutex<HashMap<(String, String), Vec<l::PresetInfo>>>,
    /// Each node's `capacity:` limits, by (tenant, node), from its `link/hello` (`room.rs`).
    pub capacity: Mutex<HashMap<(String, String), fleetlayer_protocol::room::Limits>>,
    /// The `link` version and capabilities each linked node settled on in its hello, by (tenant, node), for `/v1/fleet`
    /// (`link: {name, version, capabilities, deprecations?}`): apps offer a feature only on nodes that agreed its
    /// capability.
    pub contracts: Mutex<HashMap<(String, String), fleetlayer_protocol::contract::Answer>>,
    /// Sessions refused for room, as (tenant, `<tab>@<node>`, when), told once a node has room (`room.rs`).
    pub room_waiters: Mutex<Vec<(String, String, i64)>>,
    /// When `room::run` last looked at every tenant's nodes (milliseconds), for `/healthz`.
    pub room_looked: std::sync::atomic::AtomicI64,
    next: AtomicU64,
    /// True once the control plane is shutting down: links and streams close with "restarting" so nodes reconnect.
    closing: tokio::sync::watch::Sender<bool>,
    /// The newest stored event's ID, bumped as each is stored, so `GET /v1/events?after=&wait=` answers as soon as one
    /// arrives.
    pub new_events: tokio::sync::watch::Sender<i64>,
    /// Counts up whenever what `GET /v1/fleet` shows may have changed (a node's sessions, a node linking or
    /// unlinking, a summary, a person's mark), so a device waiting on the fleet is answered as soon as it does.
    pub fleet_changed: tokio::sync::watch::Sender<u64>,
    /// Each node's last fleet view, shared by every request that asks for it before the fleet changes again
    /// (`fleet_view::Cache`, sc-13078).
    pub fleet_views: crate::fleet_view::Cache,
    /// The revocation canary's newest results (`revocation.rs`), for `/healthz`.
    pub revocation: std::sync::Mutex<crate::revocation::Canary>,
    /// The `session.status` queue (`status.rs`), started with its first change.
    pub status_queue: std::sync::Mutex<Option<crate::status::Queue>>,
    /// How long a session missing from its node's list waits before it counts as gone, in milliseconds; 0 is
    /// [`crate::status::GONE_CONFIRM`]. Set shorter by tests.
    pub gone_confirm_ms: AtomicU64,
    /// Starts that subscriptions asked for, made one at a time by `starts::run`.
    pub starts: crate::starts::Queue,
    /// Each live link's way to be closed from outside (a provisioned machine's node suspended or removed), by
    /// (tenant, node), with its connection number.
    kicks: std::sync::Mutex<HashMap<(String, String), Kick>>,
    /// The tokens (hashes) each live link counts as, by connection number: the one it linked with, and the newest
    /// token a rotation sent over it (`node_tokens::send`). The link stays open while either is the node's.
    link_tokens: std::sync::Mutex<HashMap<u64, Vec<String>>>,
    /// Live links whose hello hasn't been welcomed yet, by connection number: not online (sc-10329: a node whose
    /// hello was refused for its key kept linking, answering pings, and showed online on its last welcomed version).
    unwelcomed: std::sync::Mutex<std::collections::HashSet<u64>>,
    /// Links waiting for their hello that asked for their challenge: the last to make way for a new one (sc-10343).
    challenged: std::sync::Mutex<std::collections::HashSet<u64>>,
    /// Why each node's latest hello was refused, and when (ms), until one is welcomed: the fleet view's `linkRefused`,
    /// so a deploy's health check can tell a node refused for its keys from a build that can't link (sc-10329).
    /// The bool: whether the refused link had been the node's (welcomed), or was a new one while the node was away.
    refused: std::sync::Mutex<HashMap<(String, String), Refused>>,
    /// Nodes refused at their hello, or whose token opens links that never prove its keys (sc-10344).
    pub alerts: crate::link_alerts::Watch,
    /// When each node last linked, and the sessions its lists left out since while it catches up (`reconnecting`).
    pub held: crate::reconnecting::Held,
}

/// Why a node's hello was refused, when (ms), and whether the refused link had been the node's.
pub type Refused = (String, i64, bool);

/// Resolves once `closing` turns true (without holding its value across an await, which isn't `Send`).
pub async fn until_closing(closing: &mut tokio::sync::watch::Receiver<bool>) {
    let _ = closing.wait_for(|c| *c).await;
}

/// The close frame links and streams get when the control plane shuts down: 1012, "service restart", so a node
/// reconnects at once.
pub fn restarting() -> Message {
    Message::Close(Some(axum::extract::ws::CloseFrame {
        code: axum::extract::ws::close_code::RESTART,
        reason: "the control plane is restarting".into(),
    }))
}

impl Links {
    /// Start shutting down: every link and stream closes.
    pub fn close_all(&self) {
        self.closing.send_replace(true);
    }

    /// A receiver that turns true when the control plane starts shutting down.
    pub fn closing(&self) -> tokio::sync::watch::Receiver<bool> {
        self.closing.subscribe()
    }

    /// Resolves once the control plane is shutting down.
    pub async fn closed(&self) {
        until_closing(&mut self.closing()).await;
    }

    /// Tell every linked node the control plane now answers at `url`, holding `proof` (`link/moved`). How many were
    /// told.
    pub async fn tell_moved(&self, url: &str, proof: &str) -> usize {
        let m = l::Moved { url: url.to_string(), proof: proof.to_string() };
        let nodes = self.nodes.lock().await;
        nodes.values().filter(|c| c.peer.notify(l::method::MOVED, &m)).count()
    }

    /// A rotation is about to send link `conn` a new token (already the node's pending one): the link counts as it too,
    /// so its promotion never closes the link (sc-9592). Only that link: another one the node's old token opened
    /// meanwhile doesn't gain it.
    pub(crate) fn rotation_sent(&self, conn: u64, new_hash: &str) {
        let mut tokens = self.link_tokens.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(h) = tokens.get_mut(&conn) {
            h.truncate(1);
            h.push(new_hash.to_string());
        }
    }

    /// The token link `conn` linked with.
    pub(crate) fn set_link_token(&self, conn: u64, hash: String) {
        self.link_tokens.lock().unwrap_or_else(|e| e.into_inner()).insert(conn, vec![hash]);
    }

    pub(crate) fn link_tokens_of(&self, conn: u64) -> Vec<String> {
        self.link_tokens.lock().unwrap_or_else(|e| e.into_inner()).get(&conn).cloned().unwrap_or_default()
    }

    /// The node's current link, with its connection number.
    pub async fn peer_conn(&self, tenant: &str, node: &str) -> Option<(Peer, u64)> {
        self.nodes.lock().await.get(&(tenant.to_string(), node.to_string())).map(|c| (c.peer.clone(), c.conn))
    }

    pub async fn peer(&self, tenant: &str, node: &str) -> Option<Peer> {
        self.nodes.lock().await.get(&(tenant.to_string(), node.to_string())).map(|c| c.peer.clone())
    }

    /// What the fleet shows may have changed: wake the devices waiting on it.
    pub fn fleet_touched(&self) {
        self.fleet_changed.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// Close every live link of `node` (a replaced one still running included): its token no longer works, so it
    /// doesn't link again. How many were closed.
    pub fn kick(&self, tenant: &str, node: &str) -> usize {
        let kicks = self.kicks.lock().unwrap_or_else(|e| e.into_inner());
        let live = kicks.get(&(tenant.to_string(), node.to_string()));
        live.iter().flat_map(|v| v.iter()).for_each(|(_, n)| n.notify_one());
        live.map_or(0, Vec::len)
    }

    /// The nodes linked now whose hello was welcomed.
    pub async fn online(&self, tenant: &str) -> Vec<String> {
        let nodes = self.nodes.lock().await;
        let unwelcomed = self.unwelcomed.lock().unwrap_or_else(|e| e.into_inner());
        nodes
            .iter()
            .filter(|((t, _), c)| t == tenant && !unwelcomed.contains(&c.conn))
            .map(|((_, n), _)| n.clone())
            .collect()
    }

    /// Close `node`'s oldest links waiting for their hello, leaving room for one more under `WAITING_LINKS`.
    fn make_way(&self, tenant: &str, node: &str) {
        let kicks = self.kicks.lock().unwrap_or_else(|e| e.into_inner());
        let unwelcomed = self.unwelcomed.lock().unwrap_or_else(|e| e.into_inner());
        let Some(live) = kicks.get(&(tenant.to_string(), node.to_string())) else { return };
        let waiting: Vec<_> = live.iter().filter(|(c, _)| unwelcomed.contains(c)).collect();
        let excess = (waiting.len() + 1).saturating_sub(WAITING_LINKS);
        if excess > 0 {
            tracing::warn!(node, "closing links that never said hello to make way for a new one");
        }
        // Links that never asked for their challenge go first, then the oldest (connection numbers rise): a link on its
        // way through its hello is closed last.
        let challenged = self.challenged.lock().unwrap_or_else(|e| e.into_inner());
        let mut waiting = waiting;
        waiting.sort_by_key(|(c, _)| (challenged.contains(c), *c));
        waiting.iter().take(excess).for_each(|(_, n)| n.notify_one());
    }

    /// Link `conn`'s hello was welcomed (or it's gone): it counts as online while it's the node's link.
    fn welcomed(&self, conn: u64) {
        self.unwelcomed.lock().unwrap_or_else(|e| e.into_inner()).remove(&conn);
    }

    /// Every tenant's nodes linked now whose hello was welcomed.
    pub async fn welcomed_nodes(&self) -> Vec<(String, String)> {
        let nodes = self.nodes.lock().await;
        let unwelcomed = self.unwelcomed.lock().unwrap_or_else(|e| e.into_inner());
        nodes.iter().filter(|(_, c)| !unwelcomed.contains(&c.conn)).map(|(k, _)| k.clone()).collect()
    }

    /// Every node whose latest hello was refused: (tenant, node) and why.
    pub fn refused_all(&self) -> Vec<((String, String), Refused)> {
        let mut out: Vec<_> = self
            .refused
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        out.sort();
        out
    }

    /// Forget why `node`'s hello was refused (it was removed).
    pub fn forget_refused(&self, tenant: &str, node: &str) {
        self.refused.lock().unwrap_or_else(|e| e.into_inner()).remove(&(tenant.to_string(), node.to_string()));
    }

    /// Why `node`'s latest hello was refused and when (ms), unless one was welcomed since.
    pub fn link_refused(&self, tenant: &str, node: &str) -> Option<Refused> {
        self.refused.lock().unwrap_or_else(|e| e.into_inner()).get(&(tenant.to_string(), node.to_string())).cloned()
    }
}

/// Forget link `conn` of `node`: its kick, its tokens and its hello's state.
fn drop_link(app: &App, tenant: &str, name: &str, conn: u64) {
    {
        let mut kicks = app.links.kicks.lock().unwrap_or_else(|e| e.into_inner());
        let key = (tenant.to_string(), name.to_string());
        if let Some(live) = kicks.get_mut(&key) {
            live.retain(|(c, _)| *c != conn);
            if live.is_empty() {
                kicks.remove(&key);
            }
        }
    }
    app.links.link_tokens.lock().unwrap_or_else(|e| e.into_inner()).remove(&conn);
    app.links.challenged.lock().unwrap_or_else(|e| e.into_inner()).remove(&conn);
    app.links.welcomed(conn);
}

/// Forgets its link on every way out of `run`, a panic included: its kick, tokens and hello state, and its place in
/// `links.nodes` if it still holds it.
struct LinkGuard {
    app: Arc<App>,
    tenant: String,
    name: String,
    conn: u64,
}

impl Drop for LinkGuard {
    fn drop(&mut self) {
        drop_link(&self.app, &self.tenant, &self.name, self.conn);
        let (app, key, conn) = (self.app.clone(), (self.tenant.clone(), self.name.clone()), self.conn);
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move { unlink(&app, key, conn).await });
        }
    }
}

/// Take link `conn` out of `links.nodes`, unless another link has taken its place.
async fn unlink(app: &App, key: (String, String), conn: u64) {
    let mut nodes = app.links.nodes.lock().await;
    if nodes.get(&key).is_some_and(|c| c.conn == conn) {
        nodes.remove(&key);
        app.links.reading_kinds.lock().await.remove(&key);
    }
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers.get("authorization")?.to_str().ok()?.strip_prefix("Bearer ")
}

pub async fn upgrade(State(app): State<Arc<App>>, headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    let Some(token) = bearer(&headers) else {
        return (StatusCode::UNAUTHORIZED, "a node token is needed").into_response();
    };
    let node = match db::node_for_token(&app.db, token).await {
        Ok(Some(n)) => n,
        Ok(None) => return (StatusCode::UNAUTHORIZED, "unknown node token").into_response(),
        Err(e) => {
            tracing::error!("looking up a node token: {e}");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    // Past the cap, the oldest waiting link makes way: refusing the new one would let a copied token's idle links
    // keep the node itself from linking.
    app.links.make_way(&node.0, &node.1);
    let token_hash = db::hash(token);
    ws.on_upgrade(move |socket| run(app, node, token_hash, socket))
}

async fn run(app: Arc<App>, (tenant, name): (String, String), token_hash: String, socket: WebSocket) {
    let conn = app.links.next.fetch_add(1, Ordering::Relaxed);
    let (mut sink, mut stream) = socket.split();
    let (in_tx, in_rx) = mpsc::channel::<String>(256);
    let (out_tx, mut out_rx) = mpsc::channel::<String>(256);
    let mut closing = app.links.closing();
    let writer = tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = crate::link::until_closing(&mut closing) => break,
                frame = out_rx.recv() => match frame {
                    Some(frame) => {
                        if sink.send(Message::Text(frame.into())).await.is_err() {
                            return;
                        }
                    }
                    None => break,
                },
            }
        }
        // At shutdown the link's other tasks end too, and its frames can run out before this sees the shutdown:
        // the node is told the control plane is restarting either way, so it reconnects at once.
        if *closing.borrow() {
            let _ = sink.send(restarting()).await;
        }
        let _ = sink.close().await;
    });
    app.links.unwelcomed.lock().unwrap_or_else(|e| e.into_inner()).insert(conn);
    // Before its handler takes requests: its hello checks this token (sc-10329).
    app.links.set_link_token(conn, token_hash.clone());
    let _guard = LinkGuard { app: app.clone(), tenant: tenant.clone(), name: name.clone(), conn };
    let kicked = Arc::new(tokio::sync::Notify::new());
    let (hello_tx, mut hello_rx) = tokio::sync::watch::channel(None::<bool>);
    let handler = Arc::new(FromNode {
        app: app.clone(),
        tenant: tenant.clone(),
        node: name.clone(),
        conn,
        kicked: kicked.clone(),
        hello: hello_tx,
        peer: Default::default(),
        challenge: Default::default(),
        ignored: Default::default(),
    });
    let (peer, mut task) = fleetlayer_plugin::connect_frames(in_rx, out_tx, handler.clone());
    // Before the node's first frame is read: its hello routes to the link through this.
    let _ = handler.peer.set(peer.clone());
    let reader = tokio::spawn(async move {
        while let Some(Ok(msg)) = stream.next().await {
            match msg {
                Message::Text(t) => {
                    if in_tx.send(t.to_string()).await.is_err() {
                        break;
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
    });
    // What waits for a node that stopped reading is capped: readings (each replaced by the next) go first, and
    // nothing else is ever dropped (sc-8996).
    peer.limit_out(OUT_LIMIT, &[fleetlayer_protocol::link::method::READING_UPDATE]);
    app.links
        .kicks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry((tenant.clone(), name.clone()))
        .or_default()
        .push((conn, kicked.clone()));

    // It's the node's link only once its hello is welcomed, its keys checked against their pins (sc-10343): until
    // then it serves nothing but its hello and pings, isn't routed to, and doesn't displace the node's live link. A
    // hello refused, none in time, or the link gone first: it closes.
    let welcomed = tokio::select! {
        // A welcome first: one that came as the link was kicked must still be seen, or it would be unlinked unrouted.
        biased;
        h = hello_rx.wait_for(Option::is_some) => h.is_ok_and(|h| *h == Some(true)),
        _ = &mut task => false,
        _ = tokio::time::sleep(HELLO_WAIT) => false,
        _ = kicked.notified() => false,
    };
    if !welcomed {
        tracing::info!(node = %name, "closing a link whose hello wasn't welcomed");
        if !*app.links.closing().borrow() {
            crate::link_alerts::closed_unwelcomed(&app, &tenant, &name);
        }
        drop_link(&app, &tenant, &name, conn);
        unlink(&app, (tenant.clone(), name.clone()), conn).await; // Its hello may have been welcomed as it ended.
        // Its refusal goes out first, so the node can say why; then the writer ends with the link's frames.
        tokio::time::sleep(Duration::from_millis(200)).await;
        task.abort();
        reader.abort();
        let _ = tokio::time::timeout(Duration::from_secs(2), writer).await;
        return;
    }
    if let Some(live) = app.links.kicks.lock().unwrap_or_else(|e| e.into_inner()).get(&(tenant.clone(), name.clone())) {
        // A link this one replaces closes now, rather than running on until its socket does.
        live.iter().filter(|(c, _)| *c != conn).for_each(|(_, n)| n.notify_one());
    }
    // The token may have been withdrawn (a suspension) between its check and the line above, which a kick then
    // missed: check it once more now that a kick reaches this link.
    if !token_still_valid(&app.db, &tenant, &name, &token_hash).await.unwrap_or(false) {
        kicked.notify_one();
    }
    app.links.held.linked(&tenant, &name);
    app.links.fleet_touched();
    tracing::info!(node = %name, tenant = %tenant, "node linked");
    crate::plane::linked(&tenant, &name);
    // Its sessions paused for usage, which replace the set it kept while away.
    crate::pausing::send_set(&app, &tenant, &name).await;
    // Which of its sessions may carry on on the overflow account (sc-12809).
    crate::overflow::publish(&app, &tenant, &name).await;
    // Says to it whose answer never came (a link that closed mid-say): it may know what became of them (sc-10593).
    tokio::spawn(crate::say_outcomes::on_link(app.clone(), tenant.clone(), name.clone()));

    let pinger = tokio::spawn(watch_node(
        app.clone(),
        (tenant.clone(), name.clone()),
        conn,
        token_hash.clone(),
        peer.clone(),
        PINGS,
    ));
    let shutting_down = tokio::select! {
        _ = &mut task => false,
        ended = pinger => {
            match ended.unwrap_or(Ended::Silent) {
                Ended::Withdrawn => tracing::info!(node = %name, "closing the link of a node whose token was withdrawn"),
                Ended::Unchecked => tracing::warn!(
                    node = %name,
                    "closing the link of a node whose token couldn't be checked {UNCHECKED_PINGS} pings running"
                ),
                Ended::Silent => tracing::warn!(node = %name, "node missed {MISSED_PINGS} pings; dropping its link"),
                Ended::Unanswered => tracing::warn!(
                    node = %name,
                    "node left a request unanswered and then a ping; dropping its link (asleep, or its network gone)"
                ),
            }
            false
        }
        _ = app.links.closed() => true,
        _ = kicked.notified() => {
            tracing::info!(node = %name, "closing the link of a node whose token was withdrawn");
            false
        }
    };
    drop_link(&app, &tenant, &name, conn);
    // "Last seen" is written every few minutes while linked: its end is written too, so a client tells a node that
    // just unlinked (a deploy's restart, a relink) from one that's been gone a while.
    if let Err(e) = db::node_alive(&app.db, &tenant, &name).await {
        tracing::warn!(node = %name, "recording when a node's link ended: {e}");
    }
    reader.abort();
    if shutting_down {
        // Let the close frame out, so the node knows to reconnect.
        let _ = tokio::time::timeout(Duration::from_secs(2), writer).await;
    } else {
        writer.abort();
    }
    unlink(&app, (tenant.clone(), name.clone()), conn).await;
    app.links.fleet_touched();
    // Its sessions stay listed as reconnecting for a while: a client waiting on a change hears when they go.
    crate::reconnecting::touch_at(&app, db::now_ms() + crate::reconnecting::grace());
    tracing::info!(node = %name, "node unlinked");
}

#[path = "link_watch.rs"]
mod watch;
use watch::{PINGS, watch_node};

struct FromNode {
    app: Arc<App>,
    tenant: String,
    node: String,
    /// Its link's connection number.
    conn: u64,
    /// Closes its link (a refused hello).
    kicked: Arc<tokio::sync::Notify>,
    /// Its hello's outcome, once there is one: welcomed or refused.
    hello: tokio::sync::watch::Sender<Option<bool>>,
    /// Its link, set before the node's first frame is read: a welcomed hello puts it in `links.nodes`.
    peer: std::sync::OnceLock<Peer>,
    /// The challenge it was given (`link/challenge`), until a hello uses it.
    challenge: std::sync::Mutex<Option<String>>,
    /// It sent a notification before its hello was welcomed (logged once per link).
    ignored: std::sync::atomic::AtomicBool,
}

#[path = "link_hello.rs"]
mod hello;

impl FromNode {
    /// This node as a subject, for requests not made by one of its sessions.
    fn me(&self) -> String {
        format!("-@{}", self.node)
    }

    /// The node's tenant's policy, which names the roles.
    async fn policy(&self) -> Result<Arc<crate::policy::Compiled>, RpcError> {
        self.app.authz.policy(&self.app.db, &self.tenant).await.map_err(RpcError::internal)
    }

    /// A node subscribes only its own sessions.
    fn own(&self, target: &str) -> Result<(), RpcError> {
        match crate::route::split_target(target) {
            Some((_, node)) if node == self.node => Ok(()),
            _ => Err(RpcError::refused(format!("node {} can act only for its own sessions, not {target}", self.node))),
        }
    }
}

/// Sync deliveries still owed where `node` is the source or the target: `(bundle, source, target)`.
pub async fn owed(app: &App, tenant: &str, node: &str) -> Vec<(String, String, String)> {
    use sqlx::Row;
    sqlx::query("SELECT bundle, source, target FROM sync_pending WHERE tenant = ? AND (target = ? OR source = ?)")
        .bind(tenant)
        .bind(node)
        .bind(node)
        .fetch_all(&app.db)
        .await
        .unwrap_or_default()
        .iter()
        .map(|r| (r.get(0), r.get(1), r.get(2)))
        .collect()
}

/// Ask each online source that owes `node` a bundle (or that `node` owes one to an online target) to seal it again.
pub async fn send_owed(app: &App, tenant: &str, node: &str) {
    for (bundle, source, target) in owed(app, tenant, node).await {
        if app.links.peer(tenant, &target).await.is_none() {
            continue;
        }
        if let Some(peer) = app.links.peer(tenant, &source).await {
            peer.notify(l::method::SYNC_WANTED, &json!({"bundle": bundle, "node": target}));
        }
    }
}

/// The longest a call target may be, and the most targets one call may name.
const TARGET_MAX: usize = 300;
const TARGETS_MAX: usize = 100;

/// `link/tool_call`: the node serving a tool stream asks whether its caller may make a call. The caller and the tool
/// are the stream's, as recorded when it was opened, and only the node serving it may ask.
pub(crate) async fn tool_call(
    app: &App,
    tenant: &str,
    node: &str,
    c: l::ToolCall,
) -> Result<l::ToolCallDecision, RpcError> {
    use sqlx::Row;
    let row = sqlx::query(
        "SELECT tool, caller FROM tool_connections WHERE tenant = ? AND stream_id = ? AND server_node = ? AND closed_at IS NULL",
    )
    .bind(tenant)
    .bind(&c.stream_id)
    .bind(node)
    .fetch_optional(&app.db)
    .await
    .map_err(RpcError::internal)?;
    let Some(row) = row else {
        return Err(RpcError::refused(format!("{node} serves no open tool stream with that ID")));
    };
    let (tool, caller): (String, String) = (row.get(0), row.get(1));
    let waiter = match waited(app, tenant, &caller, &c).await? {
        Ok(w) => w,
        Err(answer) => return Ok(answer),
    };
    if c.targets.is_empty() || c.targets.len() > TARGETS_MAX {
        return Err(RpcError::invalid_params(format!("a call names 1 to {TARGETS_MAX} targets")));
    }
    if c.args_hash.len() > 128 || c.detail.as_ref().is_some_and(|d| d.len() > 8192) {
        return Err(RpcError::invalid_params("argsHash or detail is too long"));
    }
    let mut targets = Vec::with_capacity(c.targets.len());
    for t in &c.targets {
        if t.is_empty()
            || t.len() > TARGET_MAX
            || t.contains('@')
            || t.chars().any(|c| c.is_control() || fleetlayer_protocol::plain::is_hidden(c))
        {
            return Err(RpcError::invalid_params(format!(
                "a call target is 1 to {TARGET_MAX} characters, with no @, control or hidden characters"
            )));
        }
        targets.push(format!("tool:{tool}/{t}@{node}"));
    }
    let call = crate::authz::CallContext {
        args_hash: &c.args_hash,
        detail: c.detail.as_deref(),
        audit: None,
        always_ask: c.always_ask,
        once: false,
        owner: None,
        waiter,
    };
    let mut reasons = vec![];
    let mut approval = None;
    let mut to_spend = vec![];
    // Every target first, spending nothing; then the approvals `for: once` it relies on, all or none.
    for target in &targets {
        let out =
            crate::authz::check_call(app, tenant, &caller, "call", target, call, c.justification.as_deref()).await?;
        if let Some(e) = out.refusal {
            // The first refusal decides; a wait for approval names the request.
            let decision = if out.pending.is_some() { "pending" } else { "denied" };
            return Ok(l::ToolCallDecision {
                decision: decision.into(),
                approval: out.pending,
                reason: e.message,
                call_id: None,
            });
        }
        reasons.push(format!("{target}: {}", out.because.join(", ")));
        approval = approval.or(out.pending);
        to_spend.extend(out.to_spend);
    }
    to_spend.sort();
    to_spend.dedup();
    if !crate::approvals::spend_all(&app.db, tenant, &to_spend).await.map_err(RpcError::internal)? {
        let reason =
            "another call with the same arguments used its approval just now: make the call again to ask again";
        for target in &targets {
            let e = crate::audit::Entry {
                decision: "denied".into(),
                subject: caller.clone(),
                verb: "call".into(),
                target: target.clone(),
                reason: reason.into(),
            };
            app.audit.record(&app.db, tenant, e).await.map_err(RpcError::internal)?;
        }
        return Ok(l::ToolCallDecision {
            decision: "denied".into(),
            approval: None,
            reason: reason.into(),
            call_id: None,
        });
    }
    // A call on a provisioner's tool is recorded, so the provisioner can cite it for the node it makes (sc-9206).
    let call_id = crate::provision::record_call(app, tenant, node, &tool, &caller, &c.targets)
        .await
        .map_err(RpcError::internal)?;
    Ok(l::ToolCallDecision { decision: "allowed".into(), approval, reason: reasons.join("; "), call_id })
}

/// A shared command's name: what node.yaml may call one (the node checks the same).
pub fn valid_command_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 64
        && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && n.starts_with(|c: char| c.is_ascii_alphanumeric())
}

/// `link/command_call`: the node serving a command stream asks whether its caller may run the command with the
/// arguments it was given. The caller and the command are the stream's, as recorded when it was opened, and only the
/// node serving it may ask. Decided as verb `run` on `command:<name>@<node>`; the detail (the program and arguments it
/// will run, and its files whole) goes to the person when asked, and the audit text (files by hash) into the audit log.
pub(crate) async fn command_call(
    app: &App,
    tenant: &str,
    node: &str,
    c: l::ToolCall,
) -> Result<l::ToolCallDecision, RpcError> {
    use sqlx::Row;
    let row = sqlx::query(
        "SELECT tool, caller FROM tool_connections WHERE tenant = ? AND stream_id = ? AND server_node = ? AND closed_at IS NULL",
    )
    .bind(tenant)
    .bind(&c.stream_id)
    .bind(node)
    .fetch_optional(&app.db)
    .await
    .map_err(RpcError::internal)?;
    let Some(row) = row else {
        return Err(RpcError::refused(format!("{node} serves no open command stream with that ID")));
    };
    let (stream, caller): (String, String) = (row.get(0), row.get(1));
    let Some(command) = stream.strip_prefix("command:").filter(|n| valid_command_name(n)) else {
        return Err(RpcError::refused(format!("{node} serves no open command stream with that ID")));
    };
    let waiter = match waited(app, tenant, &caller, &c).await? {
        Ok(w) => w,
        Err(answer) => return Ok(answer),
    };
    if !c.targets.is_empty() {
        return Err(RpcError::invalid_params("a command run names no targets: the stream names the command"));
    }
    if c.args_hash.is_empty() || c.args_hash.len() > 128 {
        return Err(RpcError::invalid_params("argsHash is 1 to 128 characters"));
    }
    // What the audit log keeps is always there; the detail the person sees (with a script whole) may not be, when the
    // run's files can't be shown whole: then an `ask:` rule refuses it rather than put a part of it to the person.
    let Some(audit) = c.audit.as_deref().filter(|d| !d.is_empty() && d.len() <= 8192) else {
        return Err(RpcError::invalid_params("a command run carries its audit text (1 to 8192 bytes)"));
    };
    if c.detail.as_ref().is_some_and(|d| d.is_empty() || d.len() > 8192) {
        return Err(RpcError::invalid_params("a command run's detail is 1 to 8192 bytes"));
    }
    let target = format!("command:{command}@{node}");
    let call = crate::authz::CallContext {
        args_hash: &c.args_hash,
        detail: c.detail.as_deref(),
        audit: Some(audit),
        always_ask: false,
        once: false,
        owner: None,
        waiter,
    };
    let out = crate::authz::check_call(app, tenant, &caller, "run", &target, call, c.justification.as_deref()).await?;
    if let Some(e) = out.refusal {
        let decision = if out.pending.is_some() { "pending" } else { "denied" };
        return Ok(l::ToolCallDecision {
            decision: decision.into(),
            approval: out.pending,
            reason: e.message,
            call_id: None,
        });
    }
    let mut to_spend = out.to_spend;
    to_spend.sort();
    to_spend.dedup();
    if !crate::approvals::spend_all(&app.db, tenant, &to_spend).await.map_err(RpcError::internal)? {
        let reason = "another run with the same arguments used its approval just now: run it again to ask again";
        let e = crate::audit::Entry {
            decision: "denied".into(),
            subject: caller.clone(),
            verb: "run".into(),
            target: target.clone(),
            reason: reason.into(),
        };
        app.audit.record(&app.db, tenant, e).await.map_err(RpcError::internal)?;
        return Ok(l::ToolCallDecision {
            decision: "denied".into(),
            approval: None,
            reason: reason.into(),
            call_id: None,
        });
    }
    Ok(l::ToolCallDecision {
        decision: "allowed".into(),
        approval: None,
        reason: format!("{target}: {}", out.because.join(", ")),
        call_id: None,
    })
}

/// A call's waiter (sc-12208), checked, or the answer to a call that only withdraws or peeks: a withdrawal ends every
/// request of the waiter's nonce; a peek looks at one request and tells it its waiter is still there.
async fn waited<'c>(
    app: &App,
    tenant: &str,
    caller: &str,
    c: &'c l::ToolCall,
) -> Result<Result<crate::approvals::Waiter<'c>, l::ToolCallDecision>, RpcError> {
    use crate::approvals::Waiter;
    let waiter = match c.waiter.as_deref() {
        Some(n) if !crate::approvals::valid_waiter(n) => {
            return Err(RpcError::invalid_params("waiter is 22 to 128 URL-safe characters"));
        }
        Some(n) => Waiter::Call(n),
        None => Waiter::Missing,
    };
    if c.withdraw {
        let Waiter::Call(n) = waiter else {
            return Err(RpcError::invalid_params("a withdrawal names its waiter"));
        };
        let n = crate::approvals::withdraw(&app.db, tenant, caller, n).await.map_err(RpcError::internal)?;
        let reason = format!("withdrew {n} request(s): approving them grants nothing now");
        return Ok(Err(l::ToolCallDecision { decision: "withdrawn".into(), approval: None, reason, call_id: None }));
    }
    if let Some(id) = &c.peek {
        if let Waiter::Call(n) = waiter {
            crate::approvals::still_waiting(&app.db, tenant, caller, id, n).await.map_err(RpcError::internal)?;
        }
        return peek_approval(app, tenant, caller, id).await.map(Err);
    }
    Ok(Ok(waiter))
}

/// A peek at the stream caller's approval request: `pending`, `ready` once approved, or `denied`.
async fn peek_approval(app: &App, tenant: &str, caller: &str, id: &str) -> Result<l::ToolCallDecision, RpcError> {
    use sqlx::Row;
    let row = sqlx::query("SELECT status, expires_at FROM approvals WHERE tenant = ? AND id = ? AND subject = ?")
        .bind(tenant)
        .bind(id)
        .bind(caller)
        .fetch_optional(&app.db)
        .await
        .map_err(RpcError::internal)?;
    let Some(row) = row else { return Err(RpcError::refused(format!("no approval request {id} for {caller}"))) };
    let (status, expires): (String, Option<i64>) = (row.get(0), row.get(1));
    let live = expires.is_some_and(|e| e > crate::db::now_ms());
    let (decision, reason) = match status.as_str() {
        "pending" => ("pending", crate::approvals::waiting(app, tenant, id).await),
        "approved" if live => ("ready", format!("request {id} is approved")),
        "denied" => ("denied", format!("the person refused request {id}")),
        "withdrawn" => ("denied", format!("request {id} was withdrawn: its caller stopped waiting")),
        _ => ("denied", format!("request {id} has lapsed: make the call again to ask again")),
    };
    Ok(l::ToolCallDecision { decision: decision.into(), approval: Some(id.to_string()), reason, call_id: None })
}

/// When the person approves a `sync` request (from the hub, the API or `fleetlayer admin approvals approve`, which
/// may run as another process), tell the source node at once, so the refused version goes out without waiting for its
/// next retry. Checked every 15 seconds.
pub async fn sync_approved(app: Arc<App>) {
    use sqlx::Row;
    let mut since = db::now_ms();
    loop {
        tokio::time::sleep(Duration::from_secs(15)).await;
        let now = db::now_ms();
        let rows = sqlx::query(
            "SELECT tenant, subject, target FROM approvals WHERE verb = 'sync' AND status = 'approved'
             AND decided_at > ? AND decided_at <= ?",
        )
        .bind(since)
        .bind(now)
        .fetch_all(&app.db)
        .await;
        let rows = match rows {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!("checking new sync approvals: {e}");
                continue;
            }
        };
        since = now;
        for r in rows {
            let (tenant, subject, target): (String, String, String) = (r.get(0), r.get(1), r.get(2));
            if let Some((source, bundle, node)) = approved_sync(&subject, &target)
                && let Some(peer) = app.links.peer(&tenant, source).await
            {
                tracing::info!(bundle, source, target = node, "a sync was approved: asking the source to send it");
                peer.notify(l::method::SYNC_WANTED, &json!({"bundle": bundle, "node": node}));
            }
        }
    }
}

/// Whether the token a node linked with still lets it link: its current token, or one a rotation under way gave it.
pub(crate) async fn token_still_valid(
    db: &crate::db::Db,
    tenant: &str,
    node: &str,
    token_hash: &str,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM nodes WHERE tenant = ? AND name = ? AND (token_hash = ? OR pending_token_hash = ?))",
    )
    .bind(tenant)
    .bind(node)
    .bind(token_hash)
    .bind(token_hash)
    .fetch_one(db)
    .await
}

/// `-@<source>` and `sync:<bundle>@<target>` → (source, bundle, target).
fn approved_sync<'a>(subject: &'a str, target: &'a str) -> Option<(&'a str, &'a str, &'a str)> {
    let source = subject.strip_prefix("-@")?;
    let (bundle, node) = target.strip_prefix("sync:")?.rsplit_once('@')?;
    Some((source, bundle, node))
}

/// A session a node reports whose tab (or ID) is named like something the access policy reads as a person, a team or a
/// role (`person:nathan`): `<tab>@<node>` would read as that person wherever the policy tells people from agents by
/// the prefix. Its tab is renamed `tab-<name>` here, before it's stored, decided on or shown (the name it came with
/// kept in `meta.tabReserved`), and an `access.reserved_name` event names it once; a session whose ID is named so is
/// left out. A tab or ID of `*` or `-` (every session on the node, its shell) goes the same way, for every node
/// version (sc-11881). False: leave it out.
pub(crate) fn unreserve(app: &std::sync::Arc<App>, tenant: &str, node: &str, s: &mut Value) -> bool {
    if s["sessionId"].as_str().is_some_and(fleetlayer_protocol::ext::reserved_session_tab) {
        tracing::warn!(node, "left out a session whose ID is named like a person, team, role or plugin");
        return false;
    }
    let Some(tab) =
        s["meta"]["tab"].as_str().filter(|t| fleetlayer_protocol::ext::reserved_session_tab(t)).map(str::to_string)
    else {
        return true;
    };
    // A name the plane picks matches nothing else when copied into a rule: no glob characters (sc-11881).
    let renamed = match tab.trim() {
        "*" => "tab-star".to_string(),
        "-" => "tab-dash".to_string(),
        _ => format!("tab-{tab}"),
    };
    s["meta"]["tab"] = json!(renamed);
    s["meta"]["tabReserved"] = json!(tab);
    tracing::warn!(node, renamed = %renamed, "a session's tab is named like a person, team or role: renamed");
    let e = Event {
        channel: "access".into(),
        kind: "access.reserved_name".into(),
        subject: Some(format!("{renamed}@{node}")),
        at: jiff::Timestamp::now(),
        dedupe_key: Some(format!("reserved-tab:{node}:{tab}")),
        summary: format!(
            "A session on {node} has a tab named {tab:?}, which the access policy reads as a person, team or role: it's \
             listed as {renamed}. Rename the tab."
        ),
        body: json!({"node": node, "tab": tab, "listedAs": renamed, "sessionId": s["sessionId"]}),
    };
    let (app, tenant) = (app.clone(), tenant.to_string());
    tokio::spawn(async move {
        let _ = crate::route::publish(&app, &tenant, e, "fleetlayer control plane").await;
    });
    true
}

/// Whether `caller` (`plugin:<name>`) is the name of a session `node` lists, its tab renamed by `unreserve`: a node
/// from before sc-9592 sends a session's tab as its caller, and a tab renamed `plugin:runner` would act as that
/// plugin. Such a caller is refused while the session is listed (the plugin itself too, until the tab is renamed).
pub(crate) async fn posing_as_plugin(db: &crate::db::Db, tenant: &str, node: &str, caller: &str) -> bool {
    let norm = |n: &str| n.trim().to_ascii_lowercase();
    let c = norm(caller);
    if !c.starts_with("plugin:") {
        return false;
    }
    // Fail closed: sessions that can't be read count as posing.
    let Ok(sessions) = crate::db::node_sessions(db, tenant, node).await else { return true };
    sessions.iter().any(|s| s["meta"]["tabReserved"].as_str().is_some_and(|t| norm(t) == c))
}

#[async_trait]
impl Handler for FromNode {
    async fn request(&self, _peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
        let (app, tenant) = (&self.app, self.tenant.as_str());
        // A link serves nothing as its node until its hello is welcomed, its keys checked (sc-10343): a token without
        // the node's keys drives nothing.
        if method != ext::method::PING
            && method != l::method::HELLO
            && method != l::method::CHALLENGE
            && app.links.unwelcomed.lock().unwrap_or_else(|e| e.into_inner()).contains(&self.conn)
        {
            return Err(RpcError::refused(format!(
                "{method} before this link's hello was welcomed: say hello first (link/hello)"
            )));
        }
        // Fail closed: a method that isn't classified for authorization isn't served.
        if method != ext::method::PING && !crate::authz::LINK_METHODS.iter().any(|(m, _)| *m == method) {
            tracing::warn!(node = %self.node, method, "refused a link method that isn't classified for authorization");
            return Err(RpcError::method_not_found(method));
        }
        // A caller is one of the node's sessions (its tab or ID), `-` or `plugin:<name>`: never a name the policy reads
        // as a person, a team or a role, which `<caller>@<node>` would let a session pose as (a tab named `person:sam`).
        if let Some(c) = p.get("caller").and_then(Value::as_str)
            && crate::authz::reserved_caller(c)
        {
            tracing::warn!(node = %self.node, method, "refused a caller named like a person, team or role");
            return Err(RpcError::refused(format!(
                "a session named {c:?} can't act through the control plane: rename its tab (names starting person:, \
                 team:, role:, group:, service: or owned-by: are the access policy's)"
            )));
        }
        if let Some(c) = p.get("caller").and_then(Value::as_str)
            && posing_as_plugin(&app.db, tenant, &self.node, c).await
        {
            tracing::warn!(node = %self.node, method, "refused a plugin caller that a session's tab is named as");
            return Err(RpcError::refused(format!(
                "{c:?} is also the tab of a session on this node, so nothing acts as {c:?} until that tab is renamed \
                 (and the node updated): names starting plugin: are its plugins'"
            )));
        }
        // A node hosting an agent that talks to other fleets is served only messages and its own events (sc-8088).
        crate::peer_msgs::check_link_method(&app.db, tenant, &self.node, method).await?;
        match method {
            ext::method::PING => Ok(json!({})),
            l::method::CHALLENGE => {
                let challenge = fleetlayer_secrets::workload::nonce();
                *self.challenge.lock().unwrap_or_else(|e| e.into_inner()) = Some(challenge.clone());
                app.links.challenged.lock().unwrap_or_else(|e| e.into_inner()).insert(self.conn);
                answer(&l::Challenge { challenge })
            }
            l::method::HELLO => {
                // A link already welcomed that says hello again serves nothing more until this one is welcomed too.
                // (Newly marked: it had been welcomed.)
                let was_welcomed = app.links.unwelcomed.lock().unwrap_or_else(|e| e.into_inner()).insert(self.conn);
                let r = self.hello(p).await;
                self.hello.send_replace(Some(r.is_ok()));
                let key = (tenant.to_string(), self.node.clone());
                // Only a link that was the node's records why it was refused: a link that never proved anything (a
                // copied token, say) mustn't write the fleet view an auto-deployer acts on. Except a node that
                // isn't linked at all, which may be refused for keys remade (sc-10329): marked as unproven.
                let live = app.links.peer_conn(tenant, &self.node).await.map(|(_, c)| c);
                let record = match live {
                    Some(c) => (c == self.conn && was_welcomed).then_some(true),
                    None => Some(was_welcomed),
                };
                if let Err(e) = &r {
                    // A refused hello closes its link (sc-10343), once the answer is out.
                    let kicked = self.kicked.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        kicked.notify_one();
                    });
                    // Routed to no more meanwhile.
                    unlink(app, key.clone(), self.conn).await;
                    if let Some(was_linked) = record {
                        let reason = if e.code == fleetlayer_protocol::rpc::code::INTERNAL_ERROR {
                            "the control plane couldn't check its hello".to_string()
                        } else {
                            e.message.clone()
                        };
                        let mut refused = app.links.refused.lock().unwrap_or_else(|e| e.into_inner());
                        let changed = refused.get(&key).is_none_or(|(r, _, p)| *r != reason || *p != was_linked);
                        refused.insert(key, (reason, crate::db::now_ms(), was_linked));
                        drop(refused);
                        if changed || was_welcomed {
                            app.links.fleet_touched();
                        }
                        if changed {
                            let reason = &app.links.link_refused(tenant, &self.node).unwrap_or_default().0;
                            crate::link_alerts::refused(app, tenant, &self.node, reason, !was_linked);
                        }
                    }
                } else {
                    app.links.refused.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
                }
                r
            }
            l::method::INSTRUCTIONS_SHOW => {
                crate::proposals::show(&app.db, tenant, &self.node).await.map_err(RpcError::internal)
            }
            l::method::INSTRUCTIONS_PROPOSE => {
                let r: l::InstructionsPropose = params(p)?;
                crate::proposals::propose(app, tenant, &self.node, r).await
            }
            l::method::FORM_ANSWER => answer(&crate::forms::from_terminal(app, tenant, &self.node, params(p)?).await?),
            l::method::TODO_DONE => crate::todo_done::for_node(app, tenant, &self.node, params(p)?).await,
            l::method::SECRET_ASK => {
                let r: fleetlayer_secrets::workload::Ask = params(p)?;
                crate::secret_asks::file(app, tenant, &self.node, r).await
            }
            l::method::SECRET_ASK_STATUS => {
                let id = p["approval"].as_str().ok_or_else(|| RpcError::invalid_params("approval"))?;
                crate::secret_asks::status(app, tenant, &self.node, id).await
            }
            l::method::SEND => {
                let s: SendRequest = params(p)?;
                let (name, id) = (s.from.name.clone().unwrap_or_default(), s.from.session_id.clone());
                let send = crate::route::send(app, tenant, &self.node, s);
                let delivered = crate::authz::as_caller(&name, &self.node, id.as_deref(), send).await?;
                answer(&delivered)
            }
            l::method::PUBLISH => {
                // A plugin's event is from `plugin:<name>@<node>`, so the policy can let a plugin publish where the
                // node's agents may not. The node can claim any of its plugins: it's the trust boundary.
                let (who, source) = publisher(&self.node, p.get("caller").and_then(Value::as_str))?;
                let e: Event = params(p)?;
                crate::route::node_publish_allowed(&who, &e)?;
                crate::peer_msgs::refuse_contained(&app.db, tenant, &who, "publish events").await?;
                crate::authz::check(app, tenant, &who, "publish", &format!("channel:{}", e.channel)).await?;
                // A question for a person (sc-10149) notifies their phone, so it's taken only from the node's questions
                // plugin, about one of its own sessions, named as the plane knows them.
                let mut e = e;
                let asked = crate::push::question_from(app, tenant, &self.node, &who, &mut e).await?;
                let out = crate::route::publish(app, tenant, e.clone(), &source).await?;
                if asked && !out.duplicate {
                    crate::push::offer_question(tenant, &e);
                }
                answer(&out)
            }
            l::method::SUBSCRIBE => {
                // A commit subscription's wait (`--within`), in seconds.
                let within = p.get("within").and_then(Value::as_u64);
                // Runs GitHub still has going that no delivery told of, read by the node (sc-11846).
                let running: Vec<crate::hooks::Running> = match p.get("running") {
                    Some(r) if !r.is_null() => serde_json::from_value(r.clone())
                        .map_err(|e| RpcError::invalid_params(format!("running: {e}")))?,
                    _ => vec![],
                };
                let mut s: Subscription = params(p)?;
                self.own(&s.target)?;
                crate::starts::check(&s)?;
                // A start's record is the control plane's own, never taken from a request.
                if let Some(w) = &mut s.start {
                    *w = crate::db::StartWith { cwd: w.cwd.take(), harness: w.harness.take(), ..Default::default() };
                }
                crate::mentions::may_subscribe(app, tenant, &s.target, &s.channel).await?;
                crate::authz::check(app, tenant, &s.target, "subscribe", &format!("channel:{}", s.channel)).await?;
                crate::hooks::subscribe_seeing(app, tenant, &s, within, &running).await
            }
            l::method::UNSUBSCRIBE => {
                let s: Subscription = params(p)?;
                self.own(&s.target)?;
                let removed = db::unsubscribe(&app.db, tenant, &s).await.map_err(RpcError::internal)?;
                Ok(json!({"removed": removed}))
            }
            l::method::WATCH => {
                let w: l::WatchRequest = params(p)?;
                self.own(&w.target)?;
                if w.target.starts_with("plugin:") {
                    return Err(RpcError::refused("a plugin subscribes to channels; watches are for sessions"));
                }
                crate::mentions::may_subscribe(app, tenant, &w.target, &w.channel).await?;
                crate::authz::check(app, tenant, &w.target, "subscribe", &format!("channel:{}", w.channel)).await?;
                crate::watches::add_sealed(app, tenant, w).await
            }
            l::method::UNWATCH => {
                let id = p["id"].as_str().ok_or_else(|| RpcError::invalid_params("id"))?;
                let removed =
                    crate::watches::remove(&app.db, tenant, id, &self.node).await.map_err(RpcError::internal)?;
                Ok(json!({"removed": removed}))
            }
            l::method::WATCHES => {
                let watches =
                    crate::watches::list(&app.db, tenant, Some(&self.node)).await.map_err(RpcError::internal)?;
                Ok(json!({"watches": watches}))
            }
            l::method::EVENTS => {
                let r: l::EventsRequest = params(p)?;
                self.own(&r.target)?;
                let limit = i64::from(r.limit.unwrap_or(50).clamp(1, 500));
                let events = db::missed_events(&app.db, tenant, &r.target, r.channel.as_deref(), r.all, r.peek, limit)
                    .await
                    .map_err(RpcError::internal)?;
                Ok(json!({"events": events}))
            }
            l::method::SUBSCRIPTIONS => {
                let mut subs = db::subscriptions(&app.db, tenant).await.map_err(RpcError::internal)?;
                let me = self.me();
                let mut visible = vec![];
                for s in subs.drain(..) {
                    if s.target.ends_with(&format!("@{}", self.node))
                        || crate::authz::may_read(app, tenant, &me, &s.target).await
                    {
                        visible.push(s);
                    }
                }
                answer(&json!({"subscriptions": visible}))
            }
            l::method::SECRET_PUT => {
                let r: l::SecretPut = params(p)?;
                answer(&crate::secret_put::relay(app, tenant, &self.me(), r).await)
            }
            l::method::SYNC_PUBLISH => {
                let s: l::SyncPublishSealed = params(p)?;
                let mut results = vec![];
                for copy in s.copies {
                    let mut proof = None;
                    let target = format!("sync:{}@{}", s.bundle, copy.node);
                    let from = format!("-@{}", self.node);
                    let r = if let Err(e) = crate::authz::check(app, tenant, &from, "sync", &target).await {
                        Err(e.message)
                    } else {
                        match app.links.peer(tenant, &copy.node).await {
                            None => {
                                sqlx::query(
                                    "INSERT INTO sync_pending (tenant, bundle, source, target, version, since) VALUES (?, ?, ?, ?, ?, ?)
                                     ON CONFLICT (tenant, bundle, target) DO UPDATE SET source = excluded.source, version = excluded.version",
                                )
                                .bind(tenant)
                                .bind(&s.bundle)
                                .bind(&self.node)
                                .bind(&copy.node)
                                .bind(s.version as i64)
                                .bind(crate::db::now_ms())
                                .execute(&app.db)
                                .await
                                .map_err(RpcError::internal)?;
                                Err(format!("node {} is offline; it gets this version when it's back", copy.node))
                            }
                            Some(peer) => {
                                let d = l::SyncDeliver {
                                    bundle: s.bundle.clone(),
                                    version: s.version,
                                    from: self.node.clone(),
                                    sealed: copy.sealed,
                                    probe: s.probe,
                                };
                                match peer
                                    .request_within::<_, Value>(l::method::SYNC_DELIVER, &d, Duration::from_secs(60))
                                    .await
                                {
                                    // A probe's answer goes back to the source as is; it changes nothing owed.
                                    Ok(v) if s.probe => match v["proof"].as_str() {
                                        Some(pr) => {
                                            proof = Some(pr.to_string());
                                            Ok(())
                                        }
                                        None => Err(v["error"].as_str().unwrap_or("no proof").to_string()),
                                    },
                                    Ok(v) if v["applied"].as_bool() == Some(true) || v["reason"].is_string() => {
                                        let _ = sqlx::query(
                                            "DELETE FROM sync_pending WHERE tenant = ? AND bundle = ? AND target = ?",
                                        )
                                        .bind(tenant)
                                        .bind(&s.bundle)
                                        .bind(&copy.node)
                                        .execute(&app.db)
                                        .await;
                                        Ok(())
                                    }
                                    Ok(v) => Err(v["error"].as_str().unwrap_or("not applied").to_string()),
                                    Err(e) => Err(e.message),
                                }
                            }
                        }
                    };
                    results.push(l::TargetResult {
                        target: copy.node,
                        ok: r.is_ok(),
                        error: r.err(),
                        watch: None,
                        proof,
                    });
                }
                answer(&json!({"results": results}))
            }
            l::method::SYNC_DROPPED => {
                let bundle = p["bundle"].as_str().ok_or_else(|| RpcError::invalid_params("bundle"))?.to_string();
                let targets: Vec<String> =
                    serde_json::from_value(p["targets"].clone()).map_err(RpcError::invalid_params)?;
                let dropped =
                    drop_owed(&app.db, tenant, &self.node, &bundle, &targets).await.map_err(RpcError::internal)?;
                answer(&json!({"dropped": dropped}))
            }
            l::method::READING_SUBSCRIBE | l::method::READING_LATEST => {
                let kinds: Vec<String> =
                    serde_json::from_value(p["kinds"].clone()).map_err(RpcError::invalid_params)?;
                if method == l::method::READING_SUBSCRIBE {
                    app.links.reading_kinds.lock().await.insert((tenant.to_string(), self.node.clone()), kinds.clone());
                }
                let me = self.me();
                let mut out = vec![];
                for r in crate::readings::latest(&app.db, tenant, &kinds).await.map_err(RpcError::internal)? {
                    let src = r["node"].as_str().unwrap_or_default().to_string();
                    // The control plane's own readings for a node go to that node alone.
                    if src == crate::overflow::SOURCE && r["kind"] == crate::overflow::KIND {
                        if crate::overflow::for_node(&r, &self.node) {
                            out.push(r);
                        }
                    } else if src == self.node || crate::authz::may_read(app, tenant, &me, &format!("-@{src}")).await {
                        out.push(r);
                    }
                }
                answer(&json!({"readings": out}))
            }
            l::method::TOOL_OPEN => {
                let t: l::ToolOpen = params(p)?;
                if t.tool.is_empty() || t.tool.contains([':', '@', '/']) {
                    return Err(RpcError::invalid_params("a tool's name has no : @ or /"));
                }
                let caller = format!("{}@{}", t.caller, self.node);
                // The calling node names its session: a name that could pass for other text (a line break, a control
                // or hidden character) never reaches access control's own words, such as an approval's detail.
                if !crate::sensitive::valid_caller(&caller) {
                    return Err(RpcError::invalid_params(
                        "a caller's name has no line breaks, control or hidden characters, and is at most 200 long",
                    ));
                }
                // A sealed tab for the tool's node (sc-10037), passed on unread: no larger than a sealed address.
                if t.label.as_ref().is_some_and(|v| v.to_string().len() > 16 * 1024) {
                    return Err(RpcError::invalid_params("a tool caller's sealed label is at most 16 KiB"));
                }
                let target = format!("tool:{}@{}", t.tool, t.node);
                crate::authz::check_why(app, tenant, &caller, "use_tool", &target, t.justification.as_deref()).await?;
                // Opened under a sensitive tool's strong approval for a while: the stream closes when it ends, and a
                // new one is decided afresh (sc-9039). One `for: once` covers this connection until it closes.
                let until = crate::authz::strong_until(app, tenant, &caller, "use_tool", &target)
                    .await
                    .map_err(RpcError::internal)?;
                let server = app
                    .links
                    .peer(tenant, &t.node)
                    .await
                    .ok_or_else(|| RpcError::not_here(format!("node {} is offline", t.node)))?;
                let id = app
                    .streams
                    .create(&app.db, tenant, &t.tool, &self.node, &t.node, &caller)
                    .await
                    .map_err(RpcError::internal)?;
                app.streams.granted(&id, &caller, "use_tool", &target).await;
                // The session's ID as its node vouches for it: what a browser view finds the stream by (sc-10111).
                if let Some(s) = crate::browser_view::vouched_session(t.caller_session_id.as_deref()) {
                    app.streams.vouched(&id, &s).await;
                }
                if let Some(at) = until {
                    app.streams.end_at(&id, at).await;
                }
                // A stream nobody opens is forgotten.
                let (app2, id2) = (app.clone(), id.clone());
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    app2.streams.forget(&id2).await;
                });
                let serve =
                    l::ToolServe { stream_id: id.clone(), tool: t.tool.clone(), caller, label: t.label.clone() };
                if let Err(e) =
                    server.request_within::<_, Value>(l::method::TOOL_SERVE, &serve, Duration::from_secs(20)).await
                {
                    app.streams.forget(&id).await;
                    crate::streams::finish(app, &id, 0, 0, &format!("refused: {}", e.message)).await;
                    return Err(e);
                }
                answer(&l::ToolOpened { stream_id: id })
            }
            l::method::TOOL_CALL => {
                let c: l::ToolCall = params(p)?;
                answer(&tool_call(app, tenant, &self.node, c).await?)
            }
            l::method::CHAIN_CARD => answer(&crate::chain_cards::card(app, tenant, &self.node, params(p)?).await?),
            l::method::NODE_PROVISION => {
                let r: l::NodeProvision = params(p)?;
                answer(&crate::provision::provision(app, tenant, &self.node, r).await?)
            }
            l::method::NODE_SUSPEND => {
                let r: l::NodeProvisionEnd = params(p)?;
                crate::provision::suspend(app, tenant, &self.node, &r.name).await?;
                answer(&json!({}))
            }
            l::method::NODE_DEPROVISION => {
                let r: l::NodeProvisionEnd = params(p)?;
                crate::provision::deprovision(app, tenant, &self.node, &r.name).await?;
                answer(&json!({}))
            }
            l::method::COMMAND_OPEN => {
                let c: l::CommandOpen = params(p)?;
                if !valid_command_name(&c.command) {
                    return Err(RpcError::invalid_params(
                        "a command's name is 1 to 64 letters, digits, - and _, starting with a letter or digit",
                    ));
                }
                let caller = format!("{}@{}", c.caller, self.node);
                let target = format!("command:{}@{}", c.command, c.node);
                // Refused outright here; asked (and audited with its arguments) when the serving node checks the run
                // it was given (`link/command_call`), so the person sees what it will run.
                if matches!(crate::authz::dry(app, tenant, &caller, "run", &target).await, crate::authz::Dry::Denied) {
                    crate::authz::check_why(app, tenant, &caller, "run", &target, c.justification.as_deref()).await?;
                }
                let server = app
                    .links
                    .peer(tenant, &c.node)
                    .await
                    .ok_or_else(|| RpcError::not_here(format!("node {} is offline", c.node)))?;
                let id = app
                    .streams
                    .create(&app.db, tenant, &format!("command:{}", c.command), &self.node, &c.node, &caller)
                    .await
                    .map_err(RpcError::internal)?;
                app.streams.granted(&id, &caller, "run", &target).await;
                let (app2, id2) = (app.clone(), id.clone());
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    app2.streams.forget(&id2).await;
                });
                let serve = l::CommandServe {
                    stream_id: id.clone(),
                    command: c.command.clone(),
                    caller,
                    justification: c.justification.clone(),
                };
                if let Err(e) =
                    server.request_within::<_, Value>(l::method::COMMAND_SERVE, &serve, Duration::from_secs(20)).await
                {
                    app.streams.forget(&id).await;
                    crate::streams::finish(app, &id, 0, 0, &format!("refused: {}", e.message)).await;
                    return Err(e);
                }
                answer(&l::ToolOpened { stream_id: id })
            }
            l::method::COMMAND_CALL => {
                let c: l::ToolCall = params(p)?;
                answer(&command_call(app, tenant, &self.node, c).await?)
            }
            l::method::SESSION_CLOSE
            | l::method::SESSION_ANSWER
            | l::method::SESSION_COMMAND
            | l::method::SESSION_INTERRUPT
            | l::method::SESSION_SEND_NOW
            | l::method::SESSION_RESTART
            | l::method::SESSION_MODEL => {
                let r: l::SessionActRequest = params(p)?;
                if !carries(method, &r.action) {
                    return Err(RpcError::invalid_params(format!("{method} can't carry action {}", r.action.verb())));
                }
                let (caller, id) = (r.caller.clone(), r.caller_session_id.clone());
                let act = crate::route::act_session(app, tenant, &self.node, r);
                answer(&crate::authz::as_caller(&caller, &self.node, id.as_deref(), act).await?)
            }
            l::method::SESSION_TIER => {
                let t: l::SessionTier = params(p)?;
                let (caller, id) = (t.caller.clone(), t.caller_session_id.clone());
                let set = crate::pausing::set_tier(app, tenant, &self.node, t);
                answer(&crate::authz::as_caller(&caller, &self.node, id.as_deref(), set).await?)
            }
            l::method::SESSION_OVERFLOW => {
                let o: l::SessionOverflow = params(p)?;
                let (caller, id) = (o.caller.clone(), o.caller_session_id.clone());
                let set = crate::overflow::set(app, tenant, &self.node, o);
                answer(&crate::authz::as_caller(&caller, &self.node, id.as_deref(), set).await?)
            }
            l::method::OVERFLOW_CAP => {
                let o: l::OverflowCap = params(p)?;
                let (caller, id) = (o.caller.clone(), o.caller_session_id.clone());
                // Boxed: it reads the whole usage trend, and inline that would make every request's future bigger, past
                // what Cedar's checks deeper down have room for.
                let set = Box::pin(crate::overflow_cap::set_by_agent(app, tenant, &self.node, o));
                answer(&crate::authz::as_caller(&caller, &self.node, id.as_deref(), set).await?)
            }
            l::method::NOTIFY => {
                let n: l::NotifySettings = params(p)?;
                let (caller, id) = (n.caller.clone(), n.caller_session_id.clone());
                let set = crate::notify::from_agent(app, tenant, &self.node, n);
                answer(&crate::authz::as_caller(&caller, &self.node, id.as_deref(), set).await?)
            }
            l::method::ICON => {
                let i: l::Icon = params(p)?;
                let (caller, id) = (i.caller.clone(), i.caller_session_id.clone());
                let set = crate::icon_rules::from_agent(app, tenant, &self.node, i);
                answer(&crate::authz::as_caller(&caller, &self.node, id.as_deref(), set).await?)
            }
            l::method::TRANSCRIPT_SEARCH => {
                answer(&crate::route::search_transcripts(app, tenant, &self.node, params(p)?).await?)
            }
            l::method::ACT_FOR => {
                let caller = p["caller"].as_str().ok_or_else(|| RpcError::invalid_params("caller"))?;
                let person = p["forPerson"].as_str().ok_or_else(|| RpcError::invalid_params("forPerson"))?;
                let caller = format!("{caller}@{}", self.node);
                crate::route::acting_for_daily(app, tenant, &caller, person).await?;
                answer(&json!({}))
            }
            l::method::TRANSCRIPT_SEARCH_ALL => {
                let s: l::TranscriptSearchAll = params(p)?;
                let caller = format!("{}@{}", s.caller, self.node);
                match &s.for_person {
                    Some(person) => {
                        let who = crate::route::acting_for(app, tenant, &caller, person).await?;
                        let via = crate::route::PersonVia::Plugin(&caller);
                        answer(&crate::route::search_fleet_via(app, tenant, s.query, &who, via).await?)
                    }
                    None => answer(&crate::route::search_fleet(app, tenant, s.query, &caller).await?),
                }
            }
            l::method::TRANSCRIPT_READ => {
                let r: l::TranscriptRead = params(p)?;
                let (caller, id) = (r.caller.clone(), r.caller_session_id.clone());
                let read = crate::route::read_transcript(app, tenant, &self.node, r);
                answer(&crate::authz::as_caller(&caller, &self.node, id.as_deref(), read).await?)
            }
            l::method::SESSION_START => {
                let s: l::SessionStart = params(p)?;
                let (caller, id) = (s.caller.clone(), s.caller_session_id.clone());
                let start = crate::route::start_session(app, tenant, &self.node, s);
                answer(&crate::authz::as_caller(&caller, &self.node, id.as_deref(), start).await?)
            }
            l::method::SESSION_HANDOFF => {
                let h: l::SessionHandoff = params(p)?;
                let (caller, id) = (h.start.caller.clone(), h.start.caller_session_id.clone());
                let start = crate::handoffs::start(app, tenant, &self.node, h);
                answer(&crate::authz::as_caller(&caller, &self.node, id.as_deref(), start).await?)
            }
            l::method::HANDOFF_GET => answer(&crate::handoffs::get(app, tenant, &self.node, params(p)?).await?),
            l::method::TERMINAL_OPEN => {
                let mut t: l::TerminalOpen = params(p)?;
                let (by, by_id) = (t.caller.clone(), t.caller_session_id.clone());
                crate::authz::as_caller(&by, &self.node, by_id.as_deref(), async {
                    let caller = format!("{}@{}", t.caller, self.node);
                    let sealed =
                        crate::route::unseal_target(app, tenant, &caller, &t.node, &mut t.session, t.address.as_ref())
                            .await?;
                    let target = format!("{}@{}", t.session, t.node);
                    let verb = t.mode.verb();
                    if let Err(e) =
                        crate::authz::check_why(app, tenant, &caller, verb, &target, t.justification.as_deref()).await
                    {
                        return Err(if sealed {
                            crate::route::masked(app, tenant, &caller, &t.node, &t.session, e).await
                        } else {
                            e
                        });
                    }
                    let server = app
                        .links
                        .peer(tenant, &t.node)
                        .await
                        .ok_or_else(|| RpcError::not_here(format!("node {} is offline", t.node)))?;
                    let id = app
                        .streams
                        .create(&app.db, tenant, &format!("terminal:{}", t.session), &self.node, &t.node, &caller)
                        .await
                        .map_err(RpcError::internal)?;
                    app.streams.granted(&id, &caller, verb, &target).await;
                    let (app2, id2) = (app.clone(), id.clone());
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_secs(60)).await;
                        app2.streams.forget(&id2).await;
                    });
                    let serve = l::TerminalServe {
                        stream_id: id.clone(),
                        session: t.session.clone(),
                        mode: t.mode,
                        cols: t.cols,
                        rows: t.rows,
                        caller,
                    };
                    if let Err(e) = server
                        .request_within::<_, Value>(l::method::TERMINAL_SERVE, &serve, Duration::from_secs(20))
                        .await
                    {
                        app.streams.forget(&id).await;
                        crate::streams::finish(app, &id, 0, 0, &format!("refused: {}", e.message)).await;
                        return Err(e);
                    }
                    answer(&l::ToolOpened { stream_id: id })
                })
                .await
            }
            l::method::SUMMARIES_SEARCH => {
                let q = p["q"].as_str().unwrap_or_default();
                let limit = p["limit"].as_i64().unwrap_or(20).clamp(1, 200);
                let hits = if let Some(s) = p["session"].as_str() {
                    crate::summaries::timeline(&app.db, tenant, s, p["limit"].as_i64().unwrap_or(10_000)).await
                } else if let Some(m) = p["mentions"].as_str() {
                    crate::summaries::mentions(&app.db, tenant, m, limit).await
                } else {
                    crate::summaries::search(&app.db, tenant, q, limit).await
                }
                .map_err(RpcError::internal)?;
                // Only the sessions this node may read (and its own).
                let me = self.me();
                let mut visible = vec![];
                for h in hits {
                    let node = h["node"].as_str().unwrap_or_default().to_string();
                    let name = h["tab"].as_str().or(h["sessionId"].as_str()).unwrap_or_default().to_string();
                    // Decided for the session the summary is about (its ID), never for whatever has its tab now.
                    let about = format!("{name}@{node}");
                    if node == self.node
                        || crate::route::may_read_session(app, tenant, &me, &about, h["sessionId"].as_str(), &node)
                            .await
                    {
                        visible.push(h);
                    }
                }
                answer(&json!({"summaries": visible}))
            }
            l::method::FIND => {
                let text = p.get("text").and_then(Value::as_str).unwrap_or_default().to_string();
                let me = self.me();
                let found = crate::find::find(app, tenant, &text).await.map_err(RpcError::internal)?;
                // Only what this node may see, as in the fleet view (its own sessions always).
                let mut sessions = vec![];
                for r in found {
                    if sessions.len() >= crate::find::MAX {
                        break;
                    }
                    let id = r["sessionId"].as_str().unwrap_or_default().to_string();
                    if r["node"].as_str() == Some(self.node.as_str())
                        || crate::authz::may_see_session(app, tenant, &me, &crate::find::target(&r), &id).await
                    {
                        sessions.push(r);
                    }
                }
                Ok(serde_json::json!({"sessions": sessions}))
            }
            l::method::NODE_DRAIN => {
                let caller = p.get("caller").and_then(Value::as_str).unwrap_or("-");
                if caller.contains('@') || caller.chars().any(char::is_control) || caller.len() > 128 {
                    return Err(RpcError::invalid_params("caller is a tab or -"));
                }
                let node = p.get("node").and_then(Value::as_str).unwrap_or(&self.node).to_string();
                let to: Vec<String> =
                    p.get("to").and_then(|t| serde_json::from_value(t.clone()).ok()).unwrap_or_default();
                let undo = p.get("undo").and_then(Value::as_bool).unwrap_or(false);
                let why = p.get("why").and_then(Value::as_str).map(str::to_string);
                let only: Vec<String> =
                    p.get("only").and_then(|t| serde_json::from_value(t.clone()).ok()).unwrap_or_default();
                let ask = crate::room::DrainAsk { undo, to, only, reason: why };
                crate::room::drain(app, tenant, &format!("{caller}@{}", self.node), &node, ask).await
            }
            l::method::ROOM_CHECK => {
                let caller = p.get("caller").and_then(Value::as_str).unwrap_or("-");
                if caller.contains('@') || caller.chars().any(char::is_control) || caller.len() > 128 {
                    return Err(RpcError::invalid_params("caller is a tab or -"));
                }
                crate::room::check(app, tenant, &format!("{caller}@{}", self.node), &self.node).await?;
                Ok(json!({}))
            }
            // Already a Value: answered as it is, not copied once more (sc-13078).
            l::method::FLEET => crate::fleet_view::for_node(app, tenant, &self.node, p).await,
            l::method::ME => {
                let req: l::MeRequest = params(p)?;
                answer(&crate::me::answer(app, tenant, &self.node, &req.caller).await?)
            }
            l::method::ACCESS_CHECK => {
                let mut req: l::AccessCheck = params(p)?;
                if req.tenant.is_empty() {
                    req.tenant = tenant.to_string();
                }
                if req.to.starts_with("sync:") {
                    // A bundle this node would send: decided where its delivery is (this link's tenant).
                    return answer(&crate::authz::sync_check(app, tenant, &self.node, &req).await?);
                }
                answer(&crate::authz::access_check(app, &self.node, &req).await?)
            }
            l::method::ENDPOINTS => {
                let caller = p.get("caller").and_then(Value::as_str).map_or_else(|| self.me(), str::to_string);
                self.own(&caller)?;
                crate::hooks::endpoints_for(app, tenant, &caller).await
            }
            l::method::ENDPOINT_CONFIG => {
                let r: l::EndpointConfigRequest = params(p)?;
                self.own(&r.caller)?;
                crate::hooks::endpoint_config(app, tenant, &self.node, &r).await
            }
            l::method::PAGES_OPEN => answer(&crate::pages::open(app, tenant, &self.node, params(p)?).await?),
            l::method::PAGES_CHAT => answer(&crate::pages::chat(app, tenant, &self.node, params(p)?).await?),
            l::method::PAGES_EMAIL => answer(&crate::pages::email(app, tenant, &self.node, params(p)?).await?),
            l::method::AUDIT_APPEND => {
                answer(&crate::node_statements::append(&app.db, &app.audit, tenant, &self.node, params(p)?).await?)
            }
            l::method::AUDIT_CHECKPOINT => {
                answer(&crate::node_statements::checkpoint(&app.db, &app.audit, params(p)?).await?)
            }
            // Only from a guest's own interviewer session, by its node and recorded session ID.
            l::method::INTERVIEW_REPLY => answer(&crate::interviews::reply(app, tenant, &self.node, params(p)?).await?),
            l::method::INTERVIEW_NOTE => answer(&crate::interviews::note(app, tenant, &self.node, params(p)?).await?),
            l::method::SHARE => answer(&crate::shares::from_session(app, tenant, &self.node, params(p)?).await?),
            l::method::ROLE_ACTIVATE => {
                let req: l::RoleActivate = params(p)?;
                let who = format!("{}@{}", req.caller, self.node);
                let policy = self.policy().await?;
                answer(
                    &crate::windows::request(
                        app,
                        tenant,
                        &policy,
                        &who,
                        &req.role,
                        &req.hold,
                        req.justification.as_deref(),
                    )
                    .await?,
                )
            }
            l::method::ROLE_DEACTIVATE => {
                let req: l::RoleDeactivate = params(p)?;
                let who = format!("{}@{}", req.caller, self.node);
                let policy = self.policy().await?;
                if !policy.may_ask_window(&req.role, &who) {
                    return Err(RpcError::refused(format!(
                        "{who} may not close {}'s window: only its own agents and its `asked_by:` may",
                        req.role
                    )));
                }
                let closed =
                    crate::windows::deactivate(app, tenant, &req.role, &who).await.map_err(RpcError::internal)?;
                answer(&l::RoleActivated {
                    role: req.role.clone(),
                    state: if closed { "closing" } else { "off" }.into(),
                    message: if closed {
                        format!(
                            "closed {}'s window: its nodes are closing its sessions and removing what was delivered",
                            req.role
                        )
                    } else {
                        format!("{}'s window wasn't open", req.role)
                    },
                    ..Default::default()
                })
            }
            l::method::ROLE_WINDOWS => {
                let req: l::RoleWindowsRequest = params(p)?;
                let who = format!("{}@{}", req.caller, self.node);
                let policy = self.policy().await?;
                let windows =
                    crate::windows::list_for(&app.db, tenant, &policy, Some(&who)).await.map_err(RpcError::internal)?;
                answer(&l::RoleWindows { windows })
            }
            l::method::WINDOW_CLOSED => {
                let c: l::WindowClosed = params(p)?;
                crate::windows::confirmed(app, &self.node, &c).await?;
                Ok(json!({}))
            }
            _ => Err(RpcError::method_not_found(method)),
        }
    }

    async fn notification(&self, _peer: &Peer, method: &str, p: Value) {
        let (db, tenant, node) = (&self.app.db, self.tenant.as_str(), self.node.as_str());
        // Nothing a link says counts as its node's until its hello is welcomed (sc-10343), notifications included.
        if self.app.links.unwelcomed.lock().unwrap_or_else(|e| e.into_inner()).contains(&self.conn) {
            if !self.ignored.swap(true, Ordering::Relaxed) {
                tracing::warn!(node, method, "ignored a notification from a link whose hello wasn't welcomed");
            }
            return;
        }
        let r = match method {
            l::method::USAGE_DROPPED => match serde_json::from_value::<l::UsageDropped>(p) {
                Ok(d) => {
                    crate::pausing::dropped(&self.app, tenant, node, d).await;
                    Ok(())
                }
                Err(e) => Err(e.into()),
            },
            l::method::SESSIONS => match serde_json::from_value::<SessionsPush>(p) {
                Ok(mut s) => {
                    s.sessions.retain_mut(|x| unreserve(&self.app, tenant, node, x));
                    for x in &s.sessions {
                        crate::interviews::note_session(db, tenant, node, x).await;
                    }
                    let old = db::node_sessions(db, tenant, node).await.unwrap_or_default();
                    let r = db::replace_sessions(db, tenant, node, &s.sessions).await;
                    if r.is_ok() {
                        self.app.links.held.listed(&self.app, tenant, node, &old, &s.sessions);
                        crate::status::observe(&self.app, tenant, node, &old, &s.sessions, true);
                        self.app.links.fleet_touched();
                    }
                    r
                }
                Err(e) => Err(e.into()),
            },
            l::method::SESSION => match serde_json::from_value::<SessionPush>(p) {
                Ok(mut s) => {
                    if !unreserve(&self.app, tenant, node, &mut s.session) {
                        return;
                    }
                    crate::interviews::note_session(db, tenant, node, &s.session).await;
                    let id = s.session["sessionId"].as_str().unwrap_or_default();
                    let old = db::session_data(db, tenant, node, id).await.ok().flatten();
                    let r = db::upsert_session(db, tenant, node, &s.session).await;
                    if r.is_ok() {
                        let old: Vec<Value> = old.into_iter().collect();
                        crate::status::observe(&self.app, tenant, node, &old, std::slice::from_ref(&s.session), false);
                        self.app.links.fleet_touched();
                    }
                    r
                }
                Err(e) => Err(e.into()),
            },
            l::method::SESSION_GONE => match serde_json::from_value::<SessionGone>(p) {
                Ok(s) => {
                    let old = db::session_data(db, tenant, node, &s.session_id).await.ok().flatten();
                    let r = db::remove_session(db, tenant, node, &s.session_id).await;
                    if r.is_ok() {
                        let old: Vec<Value> = old.into_iter().collect();
                        match &s.renamed_to {
                            // Renamed or merged into another record (`@<pane>` → its harness's ID): gone only if that
                            // record doesn't show up either.
                            Some(to) => crate::status::observe_renamed(&self.app, tenant, node, &old, to),
                            None => crate::status::observe(&self.app, tenant, node, &old, &[], true),
                        }
                    }
                    r
                }
                Err(e) => Err(e.into()),
            },
            l::method::SESSION_PARENT => match serde_json::from_value::<l::SessionParent>(p) {
                Ok(sp) => crate::parents::from_node(&self.app, tenant, node, sp).await,
                Err(e) => Err(e.into()),
            },
            l::method::SESSION_MOVED => match serde_json::from_value::<l::SessionMoved>(p) {
                Ok(m) => crate::status::moved(&self.app, tenant, node, &m.session_id).await,
                Err(e) => Err(e.into()),
            },
            l::method::READINGS => {
                let mut readings = p["readings"].as_array().cloned().unwrap_or_default();
                // Only the control plane says which sessions may spend on the overflow account (sc-12809).
                readings.retain(|r| !r["kind"].as_str().is_some_and(crate::overflow::plane_only));
                crate::readings::publish(&self.app, tenant, node, readings).await
            }
            l::method::TOOLS => match serde_json::from_value::<l::Tools>(p) {
                Ok(t) => {
                    let key = (tenant.to_string(), node.to_string());
                    // Kept for `acl apply` and `acl explain`, which tell grants of sensitive tools from what nodes
                    // last said.
                    if let Err(e) = crate::sensitive::store(&self.app.db, tenant, node, &t.tools).await {
                        tracing::warn!(%node, "couldn't keep its tool list for acl apply and acl explain: {e}");
                    }
                    let old = self.app.links.tools.lock().await.insert(key.clone(), t.tools.clone());
                    // A tool that became sensitive: its open streams were decided without that, so they end and are
                    // decided afresh (sc-9039).
                    for tool in t.tools.iter().filter(|n| n.sensitive) {
                        let was =
                            old.as_ref().and_then(|o| o.iter().find(|o| o.name == tool.name)).map(|o| o.sensitive);
                        if was == Some(false) {
                            let ended = self.app.streams.end_tool(tenant, node, &tool.name).await;
                            if ended > 0 {
                                tracing::info!(%node, tool = %tool.name, ended, "a tool became sensitive: its streams end");
                            }
                        }
                    }
                    crate::peer_msgs::store_commands(&self.app.db, tenant, node, &t.commands).await;
                    self.app.links.commands.lock().await.insert(key.clone(), t.commands);
                    // A node an admin named as an interviewer that stopped saying so: its link goes.
                    if let Some(why) = crate::guests::role_refusal(&self.app.db, tenant, node, t.role.as_deref()).await
                    {
                        tracing::warn!(%node, "{why}");
                        crate::guests::audit_refusal(&self.app.db, tenant, node, &why).await;
                        self.app.links.kick(tenant, node);
                        return;
                    }
                    crate::guests::store_node(
                        &self.app.db,
                        tenant,
                        node,
                        t.host_user.as_deref(),
                        t.harnesses.len(),
                        t.role.as_deref(),
                    )
                    .await;
                    self.app.links.presets.lock().await.insert(key.clone(), t.presets);
                    self.app.links.harnesses.lock().await.insert(key, t.harnesses);
                    Ok(())
                }
                Err(e) => Err(e.into()),
            },
            l::method::PAGES_SPACES => {
                let spaces: Vec<String> = serde_json::from_value(p["spaces"].clone()).unwrap_or_default();
                crate::pages::claim(&self.app, tenant, node, &spaces).await;
                Ok(())
            }
            l::method::SUMMARY => {
                match serde_json::from_value::<fleetlayer_protocol::summary::SummaryEvent>(p["event"].clone()) {
                    Ok(e) => {
                        let r = crate::summaries::store(db, tenant, node, &e).await;
                        self.app.links.fleet_touched();
                        r
                    }
                    Err(e) => Err(e.into()),
                }
            }
            _ => Ok(()),
        };
        if let Err(e) = r {
            tracing::warn!(node, method, "{e}");
        }
    }
}

/// Who publishes an event `node` sends, for the policy, and the source its subscribers read: the node itself
/// (`-@<node>`), or one of its plugins when the event names one as `caller` (`plugin:<name>`).
fn publisher(node: &str, caller: Option<&str>) -> Result<(String, String), RpcError> {
    match caller {
        None => Ok((format!("-@{node}"), format!("node {node}"))),
        Some(c) => match c.strip_prefix("plugin:").filter(|n| {
            !n.is_empty() && n.len() <= 64 && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        }) {
            Some(n) => Ok((format!("plugin:{n}@{node}"), format!("{n} on {node}"))),
            None => Err(RpcError::invalid_params("caller is plugin:<name>")),
        },
    }
}

/// Whether a node's act request names the action its method is for (a `link/session_close` that carries a say, or an
/// interrupt sent as a close, is refused).
fn carries(method: &str, action: &l::SessionAction) -> bool {
    use l::SessionAction as A;
    matches!(
        (method, action),
        (l::method::SESSION_CLOSE, A::Close { .. })
            | (l::method::SESSION_ANSWER, A::Answer { .. })
            | (l::method::SESSION_COMMAND, A::Command { .. })
            | (l::method::SESSION_INTERRUPT, A::Interrupt)
            | (l::method::SESSION_SEND_NOW, A::SendNow)
            | (l::method::SESSION_RESTART, A::Restart { .. })
            | (l::method::SESSION_MODEL, A::SetModel { .. })
    )
}

/// Forget what `source` owed `targets` of `bundle` (they're no longer its targets): only its own rows, never what another
/// source owes them. Answers how many went.
async fn drop_owed(
    db: &sqlx::SqlitePool,
    tenant: &str,
    source: &str,
    bundle: &str,
    targets: &[String],
) -> Result<u64, sqlx::Error> {
    let mut dropped = 0;
    for t in targets {
        let r = sqlx::query("DELETE FROM sync_pending WHERE tenant = ? AND bundle = ? AND target = ? AND source = ?")
            .bind(tenant)
            .bind(bundle)
            .bind(t)
            .bind(source)
            .execute(db)
            .await?;
        dropped += r.rows_affected();
    }
    Ok(dropped)
}

/// The `link` version and capabilities for a node's hello (docs/compatibility.md). A node from before contracts sends no
/// offer and is taken as speaking link `protocol` with no capabilities.
fn settle_link(
    h: &Hello,
) -> Result<
    (fleetlayer_protocol::contract::Answer, fleetlayer_protocol::contract::Agreed),
    fleetlayer_protocol::contract::Mismatch,
> {
    use fleetlayer_protocol::contract;
    let before = contract::Offer { name: "link".into(), versions: [h.protocol, h.protocol], capabilities: vec![] };
    contract::get("link").answer(Some(h.contract.as_ref().unwrap_or(&before)))
}

#[cfg(test)]
#[path = "link_sync_tests.rs"]
mod sync_tests;

#[cfg(test)]
#[path = "link_act_tests.rs"]
mod act_tests;

#[cfg(test)]
#[path = "link_hello_tests.rs"]
mod hello_tests;

#[cfg(test)]
#[path = "link_ping_tests.rs"]
mod ping_tests;

#[cfg(test)]
#[path = "link_tool_open_tests.rs"]
mod tool_open_tests;
