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

const PING_EVERY: Duration = Duration::from_secs(30);
/// How often a linked node's "last seen" is written: whether it's linked now comes from the link itself.
const LAST_SEEN_EVERY: Duration = Duration::from_secs(300);
/// The most that may wait to be sent to one node, in bytes, before its readings are dropped (oldest first).
const OUT_LIMIT: usize = 16 << 20;
const MISSED_PINGS: u32 = 3;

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
    /// Why each node's latest hello was refused, and when (ms), until one is welcomed: the fleet view's `linkRefused`,
    /// so a deploy's health check can tell a node refused for its keys from a build that can't link (sc-10329).
    refused: std::sync::Mutex<HashMap<(String, String), (String, i64)>>,
    /// When each node last linked, and the sessions its lists left out since while it catches up (`reconnecting`).
    pub held: crate::reconnecting::Held,
}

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

    /// Link `conn`'s hello was welcomed (or it's gone): it counts as online while it's the node's link.
    fn welcomed(&self, conn: u64) {
        self.unwelcomed.lock().unwrap_or_else(|e| e.into_inner()).remove(&conn);
    }

    /// Why `node`'s latest hello was refused and when (ms), unless one was welcomed since.
    pub fn link_refused(&self, tenant: &str, node: &str) -> Option<(String, i64)> {
        self.refused.lock().unwrap_or_else(|e| e.into_inner()).get(&(tenant.to_string(), node.to_string())).cloned()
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
    app.links.unwelcomed.lock().unwrap_or_else(|e| e.into_inner()).insert(conn);
    // Before its handler takes requests: its hello checks this token (sc-10329).
    app.links.set_link_token(conn, token_hash.clone());
    let handler = Arc::new(FromNode { app: app.clone(), tenant: tenant.clone(), node: name.clone(), conn });
    let (peer, task) = fleetlayer_plugin::connect_frames(in_rx, out_tx, handler);
    // What waits for a node that stopped reading is capped: readings (each replaced by the next) go first, and
    // nothing else is ever dropped (sc-8996).
    peer.limit_out(OUT_LIMIT, &[fleetlayer_protocol::link::method::READING_UPDATE]);

    if let Some(old) =
        app.links.nodes.lock().await.insert((tenant.clone(), name.clone()), NodeConn { peer: peer.clone(), conn })
    {
        tracing::info!(node = %name, "a new link replaces the old one");
        drop(old);
    }
    let kicked = Arc::new(tokio::sync::Notify::new());
    {
        let mut kicks = app.links.kicks.lock().unwrap_or_else(|e| e.into_inner());
        let live = kicks.entry((tenant.clone(), name.clone())).or_default();
        // A link this one replaces closes now, rather than running on until its socket does.
        live.iter().for_each(|(_, n)| n.notify_one());
        live.push((conn, kicked.clone()));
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

    // Ends when the node's token was withdrawn without a kick reaching this link (`node remove`, `rotate-token`, a
    // person's removal: commands that run in another process), when it couldn't be checked several pings running, or
    // when the node stopped answering.
    let pinger = {
        let peer = peer.clone();
        let (app, tenant, name, token_hash) = (app.clone(), tenant.clone(), name.clone(), token_hash.clone());
        tokio::spawn(async move {
            let db = app.db.clone();
            let mut missed = 0;
            let mut db_errors = 0;
            let mut recorded = std::time::Instant::now();
            let mut dropped = 0;
            loop {
                tokio::time::sleep(PING_EVERY).await;
                // A revocation takes effect on an open link within one ping (sc-9592's revocation target).
                // A database error isn't a withdrawal: a slow disk mustn't drop every link (the next ping asks again).
                // But a link whose token can't be checked several pings running closes: it fails closed.
                let mut counts_as = app.links.link_tokens_of(conn);
                if counts_as.is_empty() {
                    counts_as.push(token_hash.clone());
                }
                let mut valid = Ok(false);
                for h in &counts_as {
                    match token_still_valid(&db, &tenant, &name, h).await {
                        Ok(true) => {
                            valid = Ok(true);
                            break;
                        }
                        Ok(false) => {}
                        Err(e) => valid = Err(e),
                    }
                }
                match valid {
                    Ok(true) => db_errors = 0,
                    Ok(false) => return Ended::Withdrawn,
                    Err(e) => {
                        db_errors += 1;
                        tracing::warn!(node = %name, "checking a linked node's token: {e}");
                        if db_errors >= MISSED_PINGS {
                            return Ended::Unchecked;
                        }
                    }
                }
                let now_dropped = peer.dropped_out();
                if now_dropped > dropped {
                    tracing::warn!(node = %name, dropped = now_dropped - dropped, "readings for a node that reads slowly were dropped to keep its queue under its cap");
                    dropped = now_dropped;
                }
                match peer.request_within::<_, Value>(ext::method::PING, &json!({}), Duration::from_secs(10)).await {
                    Ok(_) => {
                        missed = 0;
                        // "Last seen" follows a linked node, not only the moment it linked: written every few minutes,
                        // not at every ping (a write for every node every 30 seconds queued up on a slow disk).
                        if recorded.elapsed() >= LAST_SEEN_EVERY {
                            match db::node_alive(&db, &tenant, &name).await {
                                Ok(()) => recorded = std::time::Instant::now(),
                                Err(e) => tracing::warn!(node = %name, "recording that a node answered: {e}"),
                            }
                        }
                    }
                    Err(_) => {
                        missed += 1;
                        if missed >= MISSED_PINGS {
                            return Ended::Silent;
                        }
                    }
                }
            }
        })
    };
    let shutting_down = tokio::select! {
        _ = task => false,
        ended = pinger => {
            match ended.unwrap_or(Ended::Silent) {
                Ended::Withdrawn => tracing::info!(node = %name, "closing the link of a node whose token was withdrawn"),
                Ended::Unchecked => tracing::warn!(
                    node = %name,
                    "closing the link of a node whose token couldn't be checked {MISSED_PINGS} pings running"
                ),
                Ended::Silent => tracing::warn!(node = %name, "node missed {MISSED_PINGS} pings; dropping its link"),
            }
            false
        }
        _ = app.links.closed() => true,
        _ = kicked.notified() => {
            tracing::info!(node = %name, "closing the link of a node whose token was withdrawn");
            false
        }
    };
    {
        let mut kicks = app.links.kicks.lock().unwrap_or_else(|e| e.into_inner());
        let key = (tenant.clone(), name.clone());
        if let Some(live) = kicks.get_mut(&key) {
            live.retain(|(c, _)| *c != conn);
            if live.is_empty() {
                kicks.remove(&key);
            }
        }
    }
    app.links.link_tokens.lock().unwrap_or_else(|e| e.into_inner()).remove(&conn);
    app.links.welcomed(conn);
    reader.abort();
    if shutting_down {
        // Let the close frame out, so the node knows to reconnect.
        let _ = tokio::time::timeout(Duration::from_secs(2), writer).await;
    } else {
        writer.abort();
    }
    let mut nodes = app.links.nodes.lock().await;
    if nodes.get(&(tenant.clone(), name.clone())).is_some_and(|c| c.conn == conn) {
        nodes.remove(&(tenant.clone(), name.clone()));
        app.links.reading_kinds.lock().await.remove(&(tenant.clone(), name.clone()));
    }
    drop(nodes);
    app.links.fleet_touched();
    // Its sessions stay listed as reconnecting for a while: a client waiting on a change hears when they go.
    crate::reconnecting::touch_at(&app, db::now_ms() + crate::reconnecting::grace());
    tracing::info!(node = %name, "node unlinked");
}

struct FromNode {
    app: Arc<App>,
    tenant: String,
    node: String,
    /// Its link's connection number.
    conn: u64,
}

impl FromNode {
    /// A node's hello: its keys checked against their pins, then welcomed.
    async fn hello(&self, p: Value) -> Result<Value, RpcError> {
        let (app, tenant) = (&self.app, self.tenant.as_str());
        // Only a link whose token is still the node's may pin keys: after a join (which drops the sign key's pin) a
        // link of the old token is closed, and until then it mustn't pin a key of its own (sc-10329). Checked here,
        // and again in the statement that pins the sign key, so a join in between can't slip past.
        let tokens = app.links.link_tokens_of(self.conn);
        let mut current = false;
        for h in &tokens {
            if token_still_valid(&app.db, tenant, &self.node, h).await.map_err(RpcError::internal)? {
                current = true;
                break;
            }
        }
        if !current {
            return Err(RpcError::refused("this link's token is no longer the node's: link again with its new token"));
        }
        let h: Hello = params(p)?;
        let (contract, _agreed) = settle_link(&h).map_err(|m| m.rpc_error("control plane", "node"))?;
        let x = &h.public_key;
        if !crate::node_tokens::valid_public_key(x) || x.starts_with("age1pq1") {
            return Err(RpcError::invalid_params("publicKey isn't an age X25519 recipient"));
        }
        db::check_key(&app.db, tenant, &self.node, x)
            .await
            .map_err(RpcError::internal)?
            .map_err(RpcError::key_refused)?;
        let key = &h.pq_public_key;
        if !key.starts_with("age1pq1") || key.len() > 4096 {
            return Err(RpcError::invalid_params("pqPublicKey isn't an age post-quantum recipient"));
        }
        db::check_pq_key(&app.db, tenant, &self.node, key)
            .await
            .map_err(RpcError::internal)?
            .map_err(RpcError::key_refused)?;
        if let Some(key) = &h.sign_key {
            fleetlayer_secrets::workload::public_key(key)
                .map_err(|_| RpcError::invalid_params("signKey isn't an Ed25519 key in base64url"))?;
            db::check_sign_key_for(&app.db, tenant, &self.node, key, Some(&tokens))
                .await
                .map_err(RpcError::internal)?
                .map_err(RpcError::key_refused)?;
        }
        // A node that seals its own names: recorded for good, and refused while the policy names some of its
        // sessions and not others, which the plane couldn't hold for it (sc-10086).
        crate::authz::record_node_sealing(&app.db, tenant, &self.node, h.sealed_names)
            .await
            .map_err(RpcError::internal)?;
        if h.sealed_names {
            let policy = app.authz.policy(&app.db, tenant).await.map_err(RpcError::internal)?;
            if let Some(why) = policy.blocks_sealing_on(&self.node) {
                return Err(RpcError::refused(why));
            }
        }
        db::node_seen(&app.db, tenant, &self.node, &h.machine, &h.user, &h.version, h.commit.as_deref())
            .await
            .map_err(RpcError::internal)?;
        app.links.contracts.lock().await.insert((tenant.to_string(), self.node.clone()), contract.clone());
        {
            let mut caps = app.links.capacity.lock().await;
            let key = (tenant.to_string(), self.node.clone());
            match h.capacity.clone().filter(|c| !c.is_empty() && c.check().is_ok()) {
                Some(c) => caps.insert(key, c),
                None => caps.remove(&key),
            };
        }
        // Bundles owed to or by this node while one side was offline: ask each source that's online to seal
        // a fresh copy for each target that's online.
        let (app2, tenant2, me) = (app.clone(), tenant.to_string(), self.node.clone());
        let watched = h.windows.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(2)).await;
            send_owed(&app2, &tenant2, &me).await;
            // Windows it's in or watches: open ones, and closed ones it hasn't confirmed.
            if let Err(e) = crate::windows::on_link(&app2, &tenant2, &me, &watched).await {
                tracing::warn!(node = me, "telling a node about role windows: {e}");
            }
            // The fleet's instructions, again: it may have been opted out, or its files edited, meanwhile.
            crate::instructions::push_to(&app2, &tenant2, &me).await;
        });
        app.links.welcomed(self.conn);
        app.links.fleet_touched();
        answer(&Welcome {
            node: self.node.clone(),
            sealed_names: crate::route::names_sealed(),
            plane_version: Some(fleetlayer_protocol::build::VERSION.to_string()),
            plane_commit: fleetlayer_protocol::build::commit().map(str::to_string),
            contract: Some(contract),
        })
    }
}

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
    if let Some(id) = &c.peek {
        return peek_approval(app, tenant, &caller, id).await;
    }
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
    if let Some(id) = &c.peek {
        return peek_approval(app, tenant, &caller, id).await;
    }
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
        "pending" => ("pending", format!("waiting for the person to approve request {id}")),
        "approved" if live => ("ready", format!("request {id} is approved")),
        "denied" => ("denied", format!("the person refused request {id}")),
        _ => ("denied", format!("request {id} has lapsed: make the call again to ask again")),
    };
    Ok(l::ToolCallDecision { decision: decision.into(), approval: Some(id.to_string()), reason, call_id: None })
}

/// When the person approves a `sync` request (from the hub, the API or `fleetlayer-control approvals approve`, which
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
/// left out. False: leave it out.
pub(crate) fn unreserve(app: &std::sync::Arc<App>, tenant: &str, node: &str, s: &mut Value) -> bool {
    if s["sessionId"].as_str().is_some_and(fleetlayer_protocol::ext::reserved_tab) {
        tracing::warn!(node, "left out a session whose ID is named like a person, team, role or plugin");
        return false;
    }
    let Some(tab) = s["meta"]["tab"].as_str().filter(|t| fleetlayer_protocol::ext::reserved_tab(t)).map(str::to_string)
    else {
        return true;
    };
    let renamed = format!("tab-{tab}");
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
            l::method::HELLO => {
                let r = self.hello(p).await;
                let key = (tenant.to_string(), self.node.clone());
                let current = app.links.peer_conn(tenant, &self.node).await.is_some_and(|(_, c)| c == self.conn);
                if let Err(e) = &r {
                    // Not online until a hello on it is welcomed again.
                    app.links.unwelcomed.lock().unwrap_or_else(|e| e.into_inner()).insert(self.conn);
                    app.links.fleet_touched();
                    if current {
                        let reason = if e.code == fleetlayer_protocol::rpc::code::INTERNAL_ERROR {
                            "the control plane couldn't check its hello".to_string()
                        } else {
                            e.message.clone()
                        };
                        app.links.refused.lock().unwrap_or_else(|e| e.into_inner()).insert(key, (reason, crate::db::now_ms()));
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
                let mut s: Subscription = params(p)?;
                self.own(&s.target)?;
                crate::starts::check(&s)?;
                // A start's record is the control plane's own, never taken from a request.
                if let Some(w) = &mut s.start {
                    *w = crate::db::StartWith { cwd: w.cwd.take(), harness: w.harness.take(), ..Default::default() };
                }
                crate::mentions::may_subscribe(app, tenant, &s.target, &s.channel).await?;
                crate::authz::check(app, tenant, &s.target, "subscribe", &format!("channel:{}", s.channel)).await?;
                crate::hooks::subscribe(app, tenant, &s, within).await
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
                    if src == self.node || crate::authz::may_read(app, tenant, &me, &format!("-@{src}")).await {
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
            | l::method::SESSION_SEND_NOW => {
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
            l::method::TRANSCRIPT_SEARCH_ALL => {
                let s: l::TranscriptSearchAll = params(p)?;
                let who = format!("{}@{}", s.caller, self.node);
                answer(&crate::route::search_fleet(app, tenant, s.query, &who).await?)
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
            l::method::FLEET => {
                // `{"summaries": false}` leaves them out: a plugin polling for status changes needs only the sessions.
                let summaries = p.get("summaries").and_then(Value::as_bool).unwrap_or(true);
                let mut fleet = crate::api::fleet_with(app, tenant, summaries).await.map_err(RpcError::internal)?;
                let me = self.me();
                if let Some(list) = fleet["sessions"].as_array_mut() {
                    let all = std::mem::take(list);
                    for s in all {
                        let node = s["node"].as_str().unwrap_or_default().to_string();
                        let name =
                            s["meta"]["tab"].as_str().or(s["sessionId"].as_str()).unwrap_or_default().to_string();
                        let target = format!("{name}@{node}");
                        let id = s["sessionId"].as_str().unwrap_or_default();
                        if node == self.node || crate::authz::may_see_session(app, tenant, &me, &target, id).await {
                            let mut s = s;
                            // Its parent's name only to a caller that may see the parent too.
                            if let Some(parent) = s["parent"]["subject"].as_str().map(str::to_string) {
                                let theirs = crate::route::split_target(&parent).is_some_and(|(_, n)| n == self.node);
                                if !theirs && !crate::authz::may_see(app, tenant, &me, &parent).await {
                                    s.as_object_mut().map(|o| o.remove("parent"));
                                }
                            }
                            list.push(s);
                        }
                    }
                }
                // Whether this node may seal its summaries to the admins' devices (sc-9683): only a machine that's
                // the admins'. A member's own sessions stay hers.
                fleet["adminDevices"] = json!(crate::authz::admins_node(app, tenant, &self.node).await);
                // Nodes too: one this node may read nothing of (not even `-@<node>`) isn't shown at all.
                if let Some(nodes) = fleet["nodes"].as_array_mut() {
                    let all = std::mem::take(nodes);
                    for n in all {
                        let name = n["name"].as_str().unwrap_or_default().to_string();
                        if name == self.node || crate::authz::may_read(app, tenant, &me, &format!("-@{name}")).await {
                            nodes.push(n);
                        }
                    }
                }
                answer(&fleet)
            }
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
            l::method::READINGS => {
                let readings = p["readings"].as_array().cloned().unwrap_or_default();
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
mod sync_tests {
    use super::*;

    fn hello(extra: Value) -> Hello {
        let mut h = json!({"protocol": 1, "version": "0.4.29", "machine": "m", "user": "u", "publicKey": "age1x", "pqPublicKey": "age1pq1x"});
        h.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        serde_json::from_value(h).unwrap()
    }

    /// A node from before contracts is link 1; one with an offer gets the highest version both speak; one with none
    /// in common is refused with -32019 and told which side to upgrade (docs/compatibility.md).
    #[test]
    fn a_nodes_hello_settles_the_link_contract() {
        let (answer, _) = settle_link(&hello(json!({}))).unwrap();
        assert_eq!(answer.version, 1);
        let offer = fleetlayer_protocol::contract::get("link").offer();
        let (answer, agreed) = settle_link(&hello(json!({"contract": offer}))).unwrap();
        assert_eq!(answer.version, fleetlayer_protocol::contract::get("link").version);
        assert!(agreed.has("sealed-names"));
        let newer = hello(json!({"contract": {"name": "link", "versions": [90, 91], "capabilities": []}}));
        let e = settle_link(&newer).unwrap_err().rpc_error("control plane", "node");
        assert_eq!(e.code, fleetlayer_protocol::rpc::code::VERSION_MISMATCH);
        assert_eq!(e.data.unwrap()["upgrade"], "control plane");
        assert!(settle_link(&hello(json!({"protocol": 0}))).is_err());
    }

    #[test]
    fn a_plugins_event_is_published_as_the_plugin() {
        assert_eq!(publisher("agents", None).unwrap(), ("-@agents".into(), "node agents".into()));
        assert_eq!(
            publisher("agents", Some("plugin:matrix")).unwrap(),
            ("plugin:matrix@agents".into(), "matrix on agents".into())
        );
        assert!(publisher("agents", Some("planning")).is_err(), "only a plugin may be named");
        assert!(publisher("agents", Some("plugin:x@other")).is_err(), "never another node's");
        assert!(publisher("agents", Some("plugin:")).is_err());
    }

    #[test]
    fn an_approved_sync_names_its_source_bundle_and_target() {
        assert_eq!(
            approved_sync("-@laptop", "sync:file-sync/skills@server"),
            Some(("laptop", "file-sync/skills", "server"))
        );
        assert_eq!(approved_sync("ci@laptop", "sync:file-sync/skills@server"), None);
        assert_eq!(approved_sync("-@laptop", "tool:browser@server"), None);
    }

    #[tokio::test]
    async fn deliveries_owed_by_a_source_are_found_when_it_links() {
        let db = crate::db::open_memory().await.unwrap();
        let t = crate::db::DEFAULT_TENANT;
        for (b, src, tgt) in
            [("file-sync/a", "laptop", "server"), ("file-sync/b", "server", "laptop"), ("file-sync/c", "pi", "vps")]
        {
            sqlx::query(
                "INSERT INTO sync_pending (tenant, bundle, source, target, version, since) VALUES (?, ?, ?, ?, 1, 0)",
            )
            .bind(t)
            .bind(b)
            .bind(src)
            .bind(tgt)
            .execute(&db)
            .await
            .unwrap();
        }
        let app = App {
            db,
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: Default::default(),
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        };
        let mut owed = owed(&app, t, "laptop").await;
        owed.sort();
        assert_eq!(
            owed,
            [
                ("file-sync/a".to_string(), "laptop".to_string(), "server".to_string()),
                ("file-sync/b".to_string(), "server".to_string(), "laptop".to_string())
            ]
        );
        // A target the source dropped: only the source's own row goes.
        let dropped = drop_owed(&app.db, t, "laptop", "file-sync/a", &["server".to_string()]).await.unwrap();
        assert_eq!(dropped, 1);
        assert_eq!(drop_owed(&app.db, t, "laptop", "file-sync/c", &["vps".to_string()]).await.unwrap(), 0, "pi's");
        assert_eq!(super::owed(&app, t, "laptop").await.len(), 1);
    }

    /// What every ping of an open link asks (sc-9592): a token that's removed, rotated away or whose node is gone no
    /// longer counts, whichever process withdrew it (`node remove` and `rotate-token` don't reach the link to kick it).
    #[tokio::test]
    async fn a_withdrawn_token_stops_counting_for_an_open_link() {
        let db = crate::db::open_memory().await.unwrap();
        let t = crate::db::DEFAULT_TENANT;
        let valid = |name: &'static str, token: String| {
            let db = db.clone();
            async move { token_still_valid(&db, t, name, &crate::db::hash(&token)).await.unwrap() }
        };
        let laptop = crate::db::enrol(&db, t, "laptop").await.unwrap();
        assert!(valid("laptop", laptop.clone()).await);
        assert!(!valid("server", laptop.clone()).await, "another node's name");
        // Rotated now: the old token is gone, the new one counts.
        let new = crate::node_tokens::rotate_now(&db, t, "laptop").await.unwrap();
        assert!(!valid("laptop", laptop).await);
        assert!(valid("laptop", new.clone()).await);
        // The node removed.
        crate::db::remove_node(&db, t, "laptop").await.unwrap();
        assert!(!valid("laptop", new).await);
    }
}

#[cfg(test)]
mod act_tests {
    use super::*;

    #[test]
    fn a_link_act_request_carries_only_its_own_action() {
        use l::SessionAction as A;
        assert!(carries(l::method::SESSION_INTERRUPT, &A::Interrupt));
        assert!(carries(l::method::SESSION_SEND_NOW, &A::SendNow));
        assert!(carries(l::method::SESSION_CLOSE, &A::Close { discard_draft: false }));
        assert!(!carries(l::method::SESSION_CLOSE, &A::Interrupt));
        assert!(!carries(l::method::SESSION_INTERRUPT, &A::SendNow));
        assert!(!carries(
            l::method::SESSION_COMMAND,
            &A::Say { text: "yes".into(), id: None, images: vec![], files: vec![] }
        ));
        assert!(!carries(l::method::SESSION_ANSWER, &A::Close { discard_draft: false }));
    }
}

#[cfg(test)]
#[path = "link_hello_tests.rs"]
mod hello_tests;
