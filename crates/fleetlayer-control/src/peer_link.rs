//! The link between two joined planes (federation stage 2 part 2, for stage 3's messages; sc-8088), run on
//! `fleetlayer_plane::link`'s primitives: authenticated with each plane's signer, then encrypted, hybrid post-quantum.
//!
//! **The handshake**, at `/v1/peer` over TLS, as JSON-RPC text frames:
//!
//! 1. dialler → `peer/hello {protocol, suite, nonce, eph, kem}`: its nonce, ephemeral X25519 key and ephemeral ML-KEM-768
//!    encapsulation key. Another protocol or suite is refused: there's no classical fallback.
//! 2. acceptor → `{nonce, eph, ct, card}`: its nonce and ephemeral key, an ML-KEM ciphertext to the dialler's key, and
//!    its public card. The dialler checks the card is the peer it dialled and extends the history pinned for it.
//! 3. dialler → `peer/prove {card, proof}`: its card and a link proof from its signer over the transcript.
//! 4. acceptor → `{proof}`: only once the dialler's card and proof check out against an active peer's pinned history,
//!    so a stranger never gets a signature from this plane's signer.
//!
//! Then every frame is binary, sealed one way each with the session keys (`fleetlayer_plane::link::Sealer`), carrying
//! JSON-RPC. The link takes only `ping`, `peer/card`, `peer/suspended` and `peer/send` (stage 3's messages, refused
//! until they're switched on) and closes on anything else, on a frame that doesn't open, and on a text frame.
//!
//! **Keeping it honest:** a ping every 30 seconds, and the link closes when nothing has been heard for 75; the dialler
//! closes it after an hour and dials again on a new socket (new ephemeral keys, new proofs); the link closes when either
//! side's peer stops being active (suspended or removed here, `peer/suspended` from there), when the peer's card
//! expires, and when a refreshed card doesn't extend the pinned history.
//!
//! **One link per pair, dialled by the joiner** (Nathan, 4 Dec 2026: only one plane needs to be reachable). The plane
//! that joined (its peer's `role` here is `joiner`) always dials out to the inviter's address and keeps the link up,
//! reconnecting with backoff and jitter; messages go both ways over it. The inviting plane never dials, needs no
//! address for the joiner, and accepts a link only from a peer that joined it, so the two never race. A newer link
//! (a re-handshake) replaces an older one. More than four links in ten minutes holds dialling off for fifteen, with an
//! alert, which keeps both signers inside their link-proof limit (12 an hour per peer). A handshake that fails after
//! this side's proof was signed waits at least five minutes before the next.
//!
//! **Health:** an active peer with no link for ten minutes, or a card within a day of expiring, is a problem in
//! `/healthz`.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use axum::extract::ws::{Message, WebSocket};
use fleetlayer_plane::link::{self as pl, Role};
use fleetlayer_plane::{self as plane, Signed};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::Row;
use tokio::sync::{Mutex, mpsc, oneshot};

use crate::App;
use crate::db::Db;
use crate::plane::PlaneKeys;

/// How long each handshake step may take.
const STEP: Duration = Duration::from_secs(10);
const PING: Duration = Duration::from_secs(30);
/// Nothing heard for this long closes the link.
const SILENT: Duration = Duration::from_secs(75);
/// The dialler links again after this long; the acceptor closes a link older than this plus five minutes.
const REHANDSHAKE: Duration = Duration::from_secs(3600);
const FLAP_WINDOW: Duration = Duration::from_secs(600);
const FLAP_MAX: usize = 4;
const FLAP_HOLD: Duration = Duration::from_secs(900);
const BACKOFF_MIN: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(300);
/// After a handshake that failed once this side's signer had signed for it.
const AFTER_PROOF: Duration = Duration::from_secs(300);
/// An active peer with no link this long is a problem in `/healthz`.
const DOWN_PROBLEM: i64 = 600;

fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

fn b64(bytes: &[u8]) -> String {
    base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, bytes)
}

fn unb64(s: &str, what: &str) -> Result<Vec<u8>, String> {
    base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, s)
        .map_err(|_| format!("{what} isn't base64"))
}

fn unb64_32(s: &str, what: &str) -> Result<[u8; 32], String> {
    unb64(s, what)?.try_into().map_err(|_| format!("{what} isn't 32 bytes"))
}

fn random32() -> Result<[u8; 32], String> {
    Ok(rand::random())
}

// ---------------------------------------------------------------- peers as the link sees them

/// An active peer: what the link needs of its record.
#[derive(Debug, Clone)]
pub struct Peer {
    pub tenant: String,
    pub name: String,
    pub plane: String,
    pub history: Vec<Signed>,
    pub address: Option<String>,
    /// This plane's side of the join: `joiner` dials, `inviter` accepts.
    pub role: String,
}

impl Peer {
    /// Whether this side dials the link (it joined the peer).
    pub fn dials(&self) -> bool {
        self.role == "joiner"
    }
}

fn peer_of(r: &sqlx::sqlite::SqliteRow) -> Option<Peer> {
    Some(Peer {
        tenant: r.get(0),
        name: r.get(1),
        plane: r.get(2),
        history: serde_json::from_str(&r.get::<String, _>(3)).ok()?,
        address: r.get(4),
        role: r.get(5),
    })
}

macro_rules! peer_columns {
    () => {
        "SELECT tenant, name, plane_id, history, address, role FROM peers"
    };
}

/// Every active peer.
pub async fn active_peers(db: &Db) -> Vec<Peer> {
    let rows = sqlx::query(concat!(peer_columns!(), " WHERE state = 'active'")).fetch_all(db).await.unwrap_or_default();
    rows.iter().filter_map(peer_of).collect()
}

/// The active peer with this plane ID, if there is one.
pub async fn active_peer(db: &Db, plane_id: &str) -> Option<Peer> {
    let r = sqlx::query(concat!(peer_columns!(), " WHERE state = 'active' AND plane_id = ?"))
        .bind(plane_id)
        .fetch_optional(db)
        .await
        .ok()
        .flatten()?;
    peer_of(&r)
}

/// Check a card a peer sent: valid now, this peer's, and extending the history pinned for it. A longer history is
/// pinned from now on; the card is kept either way (its expiry is the link's).
async fn take_card(db: &Db, peer: &Peer, signed: &Signed, at: i64) -> Result<plane::Card, String> {
    let card = plane::check_card(signed, at)?;
    if card.id != peer.plane {
        return Err(format!("the card is plane {}'s, not {}'s", card.id, peer.plane));
    }
    if !plane::extends(&peer.history, &card.history) {
        return Err(format!("{}'s card doesn't extend the key history pinned for it", peer.name));
    }
    let history = serde_json::to_string(&card.history).map_err(|e| e.to_string())?;
    let kept = serde_json::to_string(signed).map_err(|e| e.to_string())?;
    sqlx::query(
        "UPDATE peers SET history = CASE WHEN ? > json_array_length(history) THEN ? ELSE history END, card = ?,
                          updated_at = ? WHERE plane_id = ? AND state = 'active'",
    )
    .bind(card.history.len() as i64)
    .bind(&history)
    .bind(&kept)
    .bind(at)
    .bind(&peer.plane)
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(card)
}

/// The expiry of the card kept for a peer.
async fn card_expires(db: &Db, plane_id: &str) -> Option<i64> {
    let card: String = sqlx::query_scalar("SELECT card FROM peers WHERE plane_id = ?")
        .bind(plane_id)
        .fetch_optional(db)
        .await
        .ok()??;
    let s: Signed = serde_json::from_str(&card).ok()?;
    s.payload["expires"].as_i64()
}

// ---------------------------------------------------------------- the registry

enum Out {
    Request { method: String, params: Value, reply: oneshot::Sender<Result<Value, String>> },
    Notify { method: String, params: Value },
    Close,
}

struct Handle {
    id: u64,
    since: i64,
    tx: mpsc::UnboundedSender<Out>,
}

#[derive(Default)]
struct DialState {
    dialling: bool,
    next: Option<Instant>,
    backoff: Option<Duration>,
    /// When this side first saw no link (for the higher ID's wait and for health).
    down_since: Option<(Instant, i64)>,
    held_until: Option<Instant>,
    links: VecDeque<Instant>,
    last_error: Option<String>,
}

/// The links this plane holds, by peer plane ID, and how dialling each is going.
#[derive(Default)]
pub struct Registry {
    links: Mutex<HashMap<String, Handle>>,
    dial: Mutex<HashMap<String, DialState>>,
    /// When each peer's last link closed, for `/healthz` on the side that doesn't dial.
    closed_at: Mutex<HashMap<String, i64>>,
}

/// When this control plane started: a peer it has never had a link to counts as down since then.
static STARTED: std::sync::LazyLock<i64> = std::sync::LazyLock::new(now);

static LINK_IDS: AtomicU64 = AtomicU64::new(1);

impl Registry {
    /// Whether there's a link to this peer now.
    pub async fn up(&self, plane_id: &str) -> bool {
        self.links.lock().await.contains_key(plane_id)
    }

    /// The peers with a link now, each with when it was made.
    pub async fn list(&self) -> Vec<(String, i64)> {
        self.links.lock().await.iter().map(|(k, h)| (k.clone(), h.since)).collect()
    }

    /// Keep a new link: only the joiner dials, so a second link is a re-handshake (or a reconnect after a link this
    /// side hasn't noticed is dead yet), and the newer replaces the older, which is told to close. Counts toward the
    /// flap hold.
    async fn register(&self, them: &str, h: Handle) -> bool {
        let mut links = self.links.lock().await;
        if let Some(old) = links.insert(them.to_string(), h) {
            let _ = old.tx.send(Out::Close);
        }
        drop(links);
        let mut d = self.dial.lock().await;
        let s = d.entry(them.to_string()).or_default();
        s.down_since = None;
        s.backoff = None;
        s.last_error = None;
        let t = Instant::now();
        s.links.retain(|x| t.duration_since(*x) < FLAP_WINDOW);
        s.links.push_back(t);
        true
    }

    /// The link `id` has closed: forget it, unless another replaced it already.
    async fn unregister(&self, them: &str, id: u64) {
        let mut links = self.links.lock().await;
        if links.get(them).is_some_and(|h| h.id == id) {
            links.remove(them);
            self.closed_at.lock().await.insert(them.to_string(), now());
        }
    }

    /// Close the link to a peer, if there is one (it was suspended or removed here).
    pub async fn close(&self, them: &str) {
        if let Some(h) = self.links.lock().await.remove(them) {
            let _ = h.tx.send(Out::Notify { method: "peer/suspended".into(), params: json!({}) });
            let _ = h.tx.send(Out::Close);
        }
    }

    /// Ask the peer `method` over its link, waiting at most `within`.
    pub async fn request(&self, them: &str, method: &str, params: Value, within: Duration) -> Result<Value, String> {
        let (reply, rx) = oneshot::channel();
        {
            let links = self.links.lock().await;
            let h = links.get(them).ok_or("no link to that connected fleet now")?;
            h.tx.send(Out::Request { method: method.into(), params, reply }).map_err(|_| "the link just closed")?;
        }
        tokio::time::timeout(within, rx)
            .await
            .map_err(|_| "the connected fleet didn't answer in time".to_string())?
            .map_err(|_| "the link closed before an answer".to_string())?
    }

    /// Whether this side should dial `them` now (and marks it as dialling if so). Only a joiner calls this.
    async fn dial_due(&self, them: &str) -> bool {
        if self.up(them).await {
            return false;
        }
        let mut d = self.dial.lock().await;
        let s = d.entry(them.to_string()).or_default();
        let t = Instant::now();
        if s.dialling {
            return false;
        }
        s.down_since.get_or_insert((t, now()));
        if s.held_until.is_some_and(|h| t < h) || s.next.is_some_and(|n| t < n) {
            return false;
        }
        s.dialling = true;
        true
    }

    /// A dial ended: on failure, back off (doubling from a second to five minutes; five minutes at least once this
    /// side's signer had signed); flapping holds dialling off.
    async fn dialled(&self, them: &str, failed: Option<(String, bool)>) -> Option<String> {
        let mut d = self.dial.lock().await;
        let s = d.entry(them.to_string()).or_default();
        s.dialling = false;
        let t = Instant::now();
        let mut alert = None;
        if let Some((why, after_proof)) = failed {
            let b = s.backoff.map_or(BACKOFF_MIN, |b| (b * 2).min(BACKOFF_MAX));
            s.backoff = Some(b);
            // Up to a fifth more, at random, so planes that lost their links together don't all dial at once.
            let jitter = b.mul_f64(rand::random::<f64>() / 5.0);
            s.next = Some(t + if after_proof { b.max(AFTER_PROOF) } else { b } + jitter);
            s.last_error = Some(why);
        }
        s.links.retain(|x| t.duration_since(*x) < FLAP_WINDOW);
        if s.links.len() > FLAP_MAX && s.held_until.is_none_or(|h| t >= h) {
            s.held_until = Some(t + FLAP_HOLD);
            alert = Some(format!("{} links in ten minutes: dialling is held off for fifteen minutes", s.links.len()));
        }
        alert
    }

    /// The last error dialling a peer.
    pub async fn dial_error(&self, them: &str) -> Option<String> {
        self.dial.lock().await.get(them).and_then(|s| s.last_error.clone())
    }

    /// Forget a peer's backoff (tests: a refusal after this side's proof waits five minutes).
    #[cfg(test)]
    pub async fn forget_backoff(&self, them: &str) {
        if let Some(s) = self.dial.lock().await.get_mut(them) {
            s.next = None;
            s.backoff = None;
        }
    }

    /// Whether this side holds off this peer now (flapping): handshakes it dials in are refused too.
    async fn held(&self, them: &str) -> bool {
        self.dial.lock().await.get(them).and_then(|s| s.held_until).is_some_and(|h| Instant::now() < h)
    }

    /// Problems for `/healthz`: an active peer with no link for ten minutes (with the last error).
    pub async fn problems(&self, peers: &[Peer]) -> Vec<String> {
        let links = self.links.lock().await;
        let d = self.dial.lock().await;
        let closed = self.closed_at.lock().await;
        let at = now();
        let mut out = vec![];
        for p in peers {
            if links.contains_key(&p.plane) {
                continue;
            }
            // The side that doesn't dial: down since its last link closed, or since this plane started.
            if !p.dials() {
                let since = closed.get(&p.plane).copied().unwrap_or(*STARTED);
                if at - since >= DOWN_PROBLEM {
                    out.push(format!(
                        "connected fleet {}: it hasn't linked for {} minutes (it dials this plane)",
                        p.name,
                        (at - since) / 60
                    ));
                }
                continue;
            }
            if let Some(s) = d.get(&p.plane)
                && let Some((_, since)) = s.down_since
                && at - since >= DOWN_PROBLEM
            {
                out.push(format!(
                    "connected fleet {}: no link for {} minutes{}",
                    p.name,
                    (at - since) / 60,
                    s.last_error.as_ref().map(|e| format!(" ({e})")).unwrap_or_default()
                ));
            }
        }
        out
    }
}

// ---------------------------------------------------------------- the wire

type Client = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Either end's WebSocket.
pub enum Wire {
    Server(Box<WebSocket>),
    Client(Box<Client>),
}

enum Frame {
    Text(String),
    Bin(Vec<u8>),
}

impl Wire {
    async fn send_text(&mut self, t: String) -> Result<(), String> {
        use futures::SinkExt;
        match self {
            Wire::Server(s) => s.send(Message::Text(t.into())).await.map_err(|e| e.to_string()),
            Wire::Client(c) => {
                c.send(tokio_tungstenite::tungstenite::Message::Text(t.into())).await.map_err(|e| e.to_string())
            }
        }
    }

    async fn send_bin(&mut self, b: Vec<u8>) -> Result<(), String> {
        use futures::SinkExt;
        match self {
            Wire::Server(s) => s.send(Message::Binary(b.into())).await.map_err(|e| e.to_string()),
            Wire::Client(c) => {
                c.send(tokio_tungstenite::tungstenite::Message::Binary(b.into())).await.map_err(|e| e.to_string())
            }
        }
    }

    /// The next text or binary frame; a close or an error is an error.
    async fn recv(&mut self) -> Result<Frame, String> {
        use futures::StreamExt;
        use tokio_tungstenite::tungstenite::Message as M;
        loop {
            match self {
                Wire::Server(s) => match s.recv().await {
                    None | Some(Ok(Message::Close(_))) => return Err("the other plane closed the link".into()),
                    Some(Err(e)) => return Err(e.to_string()),
                    Some(Ok(Message::Text(t))) => return Ok(Frame::Text(t.to_string())),
                    Some(Ok(Message::Binary(b))) => return Ok(Frame::Bin(b.to_vec())),
                    Some(Ok(_)) => continue,
                },
                Wire::Client(c) => match c.next().await {
                    None | Some(Ok(M::Close(_))) => return Err("the other plane closed the link".into()),
                    Some(Err(e)) => return Err(e.to_string()),
                    Some(Ok(M::Text(t))) => return Ok(Frame::Text(t.to_string())),
                    Some(Ok(M::Binary(b))) => return Ok(Frame::Bin(b.to_vec())),
                    Some(Ok(_)) => continue,
                },
            }
        }
    }

    async fn close(&mut self) {
        use futures::SinkExt;
        match self {
            Wire::Server(s) => {
                let _ = s.send(Message::Close(None)).await;
            }
            Wire::Client(c) => {
                let _ = c.close().await;
            }
        }
    }

    async fn ask(&mut self, id: u64, method: &str, params: Value) -> Result<Value, String> {
        self.send_text(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()).await?;
        let Frame::Text(t) = tokio::time::timeout(STEP, self.recv())
            .await
            .map_err(|_| "the other plane took too long".to_string())??
        else {
            return Err("a binary frame during the handshake".into());
        };
        let v: Value = serde_json::from_str(&t).map_err(|e| format!("not an answer: {e}"))?;
        if v["id"] != id {
            return Err("an answer to another request".into());
        }
        if let Some(m) = v["error"]["message"].as_str() {
            return Err(format!("the other plane refused: {m}"));
        }
        Ok(v["result"].clone())
    }
}

// ---------------------------------------------------------------- the handshake

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hello {
    pub protocol: String,
    pub suite: String,
    pub nonce: String,
    pub eph: String,
    pub kem: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HelloAnswer {
    nonce: String,
    eph: String,
    ct: String,
    card: Signed,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Prove {
    card: Signed,
    proof: Signed,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProveAnswer {
    proof: Signed,
}

/// A handshake that failed, and whether this side's signer had already signed for it.
struct Failed(String, bool);

impl<T: Into<String>> From<T> for Failed {
    fn from(e: T) -> Failed {
        Failed(e.into(), false)
    }
}

/// Dial `peer` and run the link until it closes.
async fn dial_once(app: &Arc<App>, keys: &Arc<dyn PlaneKeys>, peer: &Peer) -> Result<(), Failed> {
    let address = peer.address.as_deref().ok_or("no address for it")?;
    let ws = tokio::time::timeout(STEP, crate::peers::dial_peer(address, crate::peers::allow_private()))
        .await
        .map_err(|_| format!("{address} didn't answer"))??;
    let mut wire = Wire::Client(Box::new(ws));
    let at = now();
    let (own_signed, own) = keys.card(at)?;
    let eph = pl::Ephemeral::generate()?;
    let kem = pl::KemSecret::generate()?;
    let nonce = random32()?;
    let kem_key = kem.public();
    let hello = Hello {
        protocol: pl::PROTOCOL.into(),
        suite: pl::SUITE.into(),
        nonce: b64(&nonce),
        eph: b64(&eph.public()),
        kem: b64(&kem_key),
    };
    let a = wire.ask(1, "peer/hello", serde_json::to_value(&hello).map_err(|e| e.to_string())?).await?;
    let a: HelloAnswer = serde_json::from_value(a).map_err(|e| format!("the other plane's answer: {e}"))?;
    let theirs = take_card(&app.db, peer, &a.card, at).await?;
    let (nonce_a, eph_a, ct) = (unb64_32(&a.nonce, "nonce")?, unb64_32(&a.eph, "eph")?, unb64(&a.ct, "ct")?);
    let t = pl::transcript(
        &own.id,
        &theirs.id,
        &nonce,
        &nonce_a,
        &eph.public(),
        &eph_a,
        &kem_key,
        &ct,
        &own_signed,
        &a.card,
    );
    let (d2a, a2d) = {
        let x = eph.agree(&eph_a)?;
        let k = kem.decapsulate(&ct)?;
        pl::session_keys(&x, &k, &t)
    };
    // The ephemeral and decapsulation keys go now: nothing after this needs them.
    drop((eph, kem));
    let proof = keys.link_proof(&theirs.id, Role::Dialler, &t).await?;
    let after = |e: String| Failed(e, true);
    let b = wire.ask(2, "peer/prove", json!({"card": own_signed, "proof": proof})).await.map_err(after)?;
    let b: ProveAnswer = serde_json::from_value(b).map_err(|e| after(format!("the other plane's proof: {e}")))?;
    pl::check_proof(&theirs, &b.proof, &own.id, Role::Acceptor, &t, now()).map_err(after)?;
    let (sealer, opener) = (pl::Sealer::new(&d2a), pl::Opener::new(&a2d));
    run(app.clone(), keys.clone(), peer.clone(), Role::Dialler, wire, sealer, opener).await;
    Ok(())
}

/// The acceptor's side, once the first frame was `peer/hello`. `slot` is the unauthenticated-handshake slot, given back
/// once the dialler has proved itself.
pub async fn accept(
    app: Arc<App>,
    keys: Arc<dyn PlaneKeys>,
    socket: WebSocket,
    id: u64,
    params: Value,
    slot: Option<crate::peers::JoinSlot>,
) {
    let mut wire = Wire::Server(Box::new(socket));
    match tokio::time::timeout(STEP * 3, handshake_accept(&app, keys.as_ref(), &mut wire, id, params)).await {
        Ok(Ok((peer, sealer, opener))) => {
            drop(slot);
            run(app, keys, peer, Role::Acceptor, wire, sealer, opener).await;
        }
        Ok(Err(e)) => {
            tracing::info!("a link handshake at /v1/peer failed: {e}");
            wire.close().await;
        }
        Err(_) => {
            tracing::info!("a link handshake at /v1/peer took too long");
            wire.close().await;
        }
    }
}

fn answer(id: u64, r: Result<Value, String>) -> String {
    match r {
        Ok(v) => json!({"jsonrpc": "2.0", "id": id, "result": v}),
        Err(m) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32001, "message": m}}),
    }
    .to_string()
}

async fn handshake_accept(
    app: &App,
    keys: &dyn PlaneKeys,
    wire: &mut Wire,
    id: u64,
    params: Value,
) -> Result<(Peer, pl::Sealer, pl::Opener), String> {
    let first = async {
        let h: Hello = serde_json::from_value(params).map_err(|e| format!("peer/hello: {e}"))?;
        if h.protocol != pl::PROTOCOL || h.suite != pl::SUITE {
            return Err(format!("only {} with {} is spoken here (no classical fallback)", pl::PROTOCOL, pl::SUITE));
        }
        let (nonce_d, eph_d, kem_d) = (unb64_32(&h.nonce, "nonce")?, unb64_32(&h.eph, "eph")?, unb64(&h.kem, "kem")?);
        let at = now();
        let (own_signed, own) = keys.card(at)?;
        let (ct, k) = pl::encapsulate(&kem_d)?;
        let eph_a = pl::Ephemeral::generate()?;
        let nonce_a = random32()?;
        Ok((nonce_d, eph_d, kem_d, own_signed, own, ct, k, eph_a, nonce_a))
    }
    .await;
    let (nonce_d, eph_d, kem_d, own_signed, own, ct, k, eph_a, nonce_a) = match first {
        Ok(v) => v,
        Err(e) => {
            let _ = wire.send_text(answer(id, Err(e.clone()))).await;
            return Err(e);
        }
    };
    let reply = json!({"nonce": b64(&nonce_a), "eph": b64(&eph_a.public()), "ct": b64(&ct), "card": own_signed});
    wire.send_text(answer(id, Ok(reply))).await?;

    let Frame::Text(t) =
        tokio::time::timeout(STEP, wire.recv()).await.map_err(|_| "the dialler took too long".to_string())??
    else {
        return Err("a binary frame during the handshake".into());
    };
    let rpc: Value = serde_json::from_str(&t).map_err(|e| format!("not a request: {e}"))?;
    let id2 = rpc["id"].as_u64().ok_or("a request without an id")?;
    if rpc["method"] != "peer/prove" {
        return Err("expected peer/prove".into());
    }
    let step = async {
        let p: Prove = serde_json::from_value(rpc["params"].clone()).map_err(|e| format!("peer/prove: {e}"))?;
        let at = now();
        let claimed = plane::check_card(&p.card, at)?;
        // Only an active peer, and only its own card extending the history pinned for it.
        let peer = active_peer(&app.db, &claimed.id).await.ok_or("not an active peer of this plane")?;
        // Only the plane that joined dials: this side accepts a link only from a peer that joined it.
        if peer.dials() {
            return Err("this plane joined yours, so it dials the link: yours doesn't".to_string());
        }
        if app.links.peers.held(&peer.plane).await {
            return Err("held off for a few minutes after too many links: try again later".to_string());
        }
        let theirs = take_card(&app.db, &peer, &p.card, at).await?;
        let t = pl::transcript(
            &theirs.id,
            &own.id,
            &nonce_d,
            &nonce_a,
            &eph_d,
            &eph_a.public(),
            &kem_d,
            &ct,
            &p.card,
            &own_signed,
        );
        pl::check_proof(&theirs, &p.proof, &own.id, Role::Dialler, &t, at)?;
        let (d2a, a2d) = {
            let x = eph_a.agree(&eph_d)?;
            pl::session_keys(&x, &k, &t)
        };
        // Only now does this plane's signer sign for the link.
        let proof = keys.link_proof(&theirs.id, Role::Acceptor, &t).await?;
        Ok((peer, proof, d2a, a2d))
    }
    .await;
    match step {
        Ok((peer, proof, d2a, a2d)) => {
            wire.send_text(answer(id2, Ok(json!({"proof": proof})))).await?;
            Ok((peer, pl::Sealer::new(&a2d), pl::Opener::new(&d2a)))
        }
        Err(e) => {
            let _ = wire.send_text(answer(id2, Err(e.clone()))).await;
            Err(e)
        }
    }
}

// ---------------------------------------------------------------- the running link

/// What a peer's request asks, answered here. Part A takes only `ping`; `peer/send` (stage 3's messages) is refused
/// until messages across are switched on.
async fn serve(_app: &App, _peer: &Peer, method: &str, _params: Value) -> Result<Value, String> {
    match method {
        "ping" => Ok(json!({})),
        "peer/send" => Err("messages across connected fleets aren't switched on here yet".into()),
        _ => Err(format!("{method} isn't taken on a link")),
    }
}

#[allow(clippy::too_many_arguments)]
async fn run(
    app: Arc<App>,
    keys: Arc<dyn PlaneKeys>,
    peer: Peer,
    role: Role,
    mut wire: Wire,
    mut sealer: pl::Sealer,
    mut opener: pl::Opener,
) {
    let (tx, mut rx) = mpsc::unbounded_channel::<Out>();
    let id = LINK_IDS.fetch_add(1, Ordering::Relaxed);
    let handle = Handle { id, since: now(), tx };
    app.links.peers.register(&peer.plane, handle).await;
    tracing::info!(peer = %peer.name, role = role.as_str(), "linked to a connected fleet");
    let started = Instant::now();
    let max_age = if role == Role::Dialler { REHANDSHAKE } else { REHANDSHAKE + Duration::from_secs(300) };
    let mut last_heard = Instant::now();
    let mut pending: HashMap<u64, oneshot::Sender<Result<Value, String>>> = HashMap::new();
    let mut next_id: u64 = 1;
    let mut ping = tokio::time::interval(PING);
    let mut check = tokio::time::interval(Duration::from_secs(10));
    let mut sent_card: Option<i64> = None;
    let why: String = loop {
        let send =
            |v: Value, sealer: &mut pl::Sealer| -> Result<Vec<u8>, String> { sealer.seal(v.to_string().as_bytes()) };
        tokio::select! {
            out = rx.recv() => {
                let frame = match out {
                    Some(Out::Request { method, params, reply }) => {
                        let n = next_id;
                        next_id += 1;
                        pending.insert(n, reply);
                        send(json!({"jsonrpc": "2.0", "id": n, "method": method, "params": params}), &mut sealer)
                    }
                    Some(Out::Notify { method, params }) => {
                        send(json!({"jsonrpc": "2.0", "method": method, "params": params}), &mut sealer)
                    }
                    Some(Out::Close) | None => break "closed here".into(),
                };
                match frame {
                    Ok(f) => if let Err(e) = wire.send_bin(f).await { break e },
                    Err(e) => break e,
                }
            }
            f = wire.recv() => {
                let plain = match f {
                    Ok(Frame::Bin(b)) => match opener.open(&b) {
                        Ok(p) => p,
                        Err(e) => break e,
                    },
                    Ok(Frame::Text(_)) => break "a text frame on an encrypted link".into(),
                    Err(e) => break e,
                };
                last_heard = Instant::now();
                let Ok(v) = serde_json::from_slice::<Value>(&plain) else { break "a frame that isn't JSON".into() };
                if let Some(method) = v["method"].as_str() {
                    match (method, v.get("id").and_then(Value::as_u64)) {
                        ("peer/suspended", None) => break "the connected fleet suspended this link".into(),
                        ("peer/card", None) => {
                            let card: Result<Signed, _> = serde_json::from_value(v["params"]["card"].clone());
                            let ok = match card {
                                Ok(c) => take_card(&app.db, &peer, &c, now()).await.map(|_| ()),
                                Err(e) => Err(e.to_string()),
                            };
                            if let Err(e) = ok { break format!("a card that doesn't check out: {e}") }
                        }
                        ("ping" | "peer/send", Some(n)) => {
                            let r = serve(&app, &peer, method, v["params"].clone()).await;
                            let reply = match r {
                                Ok(v) => json!({"jsonrpc": "2.0", "id": n, "result": v}),
                                Err(m) => json!({"jsonrpc": "2.0", "id": n, "error": {"code": -32001, "message": m}}),
                            };
                            match send(reply, &mut sealer) {
                                Ok(f) => if let Err(e) = wire.send_bin(f).await { break e },
                                Err(e) => break e,
                            }
                        }
                        _ => break format!("{method} isn't taken on a link"),
                    }
                } else if let Some(n) = v["id"].as_u64() {
                    if let Some(reply) = pending.remove(&n) {
                        let r = match v["error"]["message"].as_str() {
                            Some(m) => Err(m.to_string()),
                            None => Ok(v["result"].clone()),
                        };
                        let _ = reply.send(r);
                    }
                } else {
                    break "a frame that's neither a request nor an answer".into();
                }
            }
            _ = ping.tick() => {
                if last_heard.elapsed() > SILENT {
                    break "nothing heard for 75 seconds".into();
                }
                let n = next_id;
                next_id += 1;
                match send(json!({"jsonrpc": "2.0", "id": n, "method": "ping", "params": {}}), &mut sealer) {
                    Ok(f) => if let Err(e) = wire.send_bin(f).await { break e },
                    Err(e) => break e,
                }
            }
            _ = check.tick() => {
                if started.elapsed() > max_age {
                    break "an hour: linking again".into();
                }
                if active_peer(&app.db, &peer.plane).await.is_none() {
                    if let Ok(f) = send(json!({"jsonrpc": "2.0", "method": "peer/suspended", "params": {}}), &mut sealer) {
                        let _ = wire.send_bin(f).await;
                    }
                    break "no longer an active peer here".into();
                }
                if card_expires(&app.db, &peer.plane).await.is_none_or(|e| e <= now()) {
                    break "its card expired".into();
                }
                // This plane's card refreshed: send it.
                if let Ok((signed, card)) = keys.card(now())
                    && sent_card != Some(card.issued)
                {
                    if sent_card.is_some() {
                        match send(json!({"jsonrpc": "2.0", "method": "peer/card", "params": {"card": signed}}), &mut sealer) {
                            Ok(f) => if let Err(e) = wire.send_bin(f).await { break e },
                            Err(e) => break e,
                        }
                    }
                    sent_card = Some(card.issued);
                }
            }
        }
    };
    tracing::info!(peer = %peer.name, "the link to a connected fleet closed: {why}");
    for (_, reply) in pending {
        let _ = reply.send(Err("the link closed".into()));
    }
    app.links.peers.unregister(&peer.plane, id).await;
    wire.close().await;
}

/// Every five seconds: dial each active peer that has an address and no link, when it's this side's turn.
pub async fn run_dialler(app: Arc<App>) {
    let keys: Arc<dyn PlaneKeys> = Arc::new(crate::plane::Signer(app.clone()));
    dialler(app, keys, Duration::from_secs(5)).await
}

/// The dial loop, with its keys and period (tests use a short one).
pub async fn dialler(app: Arc<App>, keys: Arc<dyn PlaneKeys>, every: Duration) {
    loop {
        tokio::time::sleep(every).await;
        if keys.card(now()).is_err() {
            continue;
        }
        for peer in active_peers(&app.db).await {
            if !peer.dials() || peer.address.is_none() || !app.links.peers.dial_due(&peer.plane).await {
                continue;
            }
            let (app, keys) = (app.clone(), keys.clone());
            tokio::spawn(async move {
                let r = dial_once(&app, &keys, &peer).await;
                let failed = r.err().map(|Failed(e, after)| (e, after));
                if let Some((e, _)) = &failed {
                    tracing::info!(peer = %peer.name, "linking to a connected fleet failed: {e}");
                }
                if let Some(why) = app.links.peers.dialled(&peer.plane, failed).await {
                    alert(&app, &peer, &why).await;
                }
            });
        }
    }
}

/// A link problem for the people who watch the plane: `peer.flapping` on `access`.
async fn alert(app: &App, peer: &Peer, why: &str) {
    let e = fleetlayer_protocol::ext::Event {
        channel: "access".into(),
        kind: "peer.flapping".into(),
        subject: Some(format!("peer:{}", peer.name)),
        at: jiff::Timestamp::now(),
        dedupe_key: None,
        summary: format!("connected fleet {}: {why}", peer.name),
        body: json!({"name": peer.name, "plane": peer.plane}),
    };
    let _ = crate::route::publish(app, &peer.tenant, e, "fleetlayer peers").await;
}

/// `/healthz`'s lines for connected fleets: no link for ten minutes, or a card within a day of expiring.
pub async fn problems(app: &App) -> Vec<String> {
    let peers = active_peers(&app.db).await;
    let mut out = app.links.peers.problems(&peers).await;
    let at = now();
    for p in &peers {
        if let Some(e) = card_expires(&app.db, &p.plane).await
            && e - at < 86_400
        {
            out.push(format!("connected fleet {}: its card expires within a day", p.name));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn dialling_backs_off_with_jitter_and_holds_off_a_flapping_peer() {
        let r = Registry::default();
        assert!(r.dial_due("b").await);
        assert!(!r.dial_due("b").await, "already dialling");
        // A failure backs off; one after our proof waits at least five minutes.
        assert!(r.dialled("b", Some(("refused".into(), true))).await.is_none());
        {
            let d = r.dial.lock().await;
            let s = &d["b"];
            assert!(s.next.unwrap() >= Instant::now() + AFTER_PROOF - Duration::from_secs(1));
            assert_eq!(s.last_error.as_deref(), Some("refused"));
        }
        assert!(!r.dial_due("b").await, "backing off");
        // More than four links in ten minutes holds dialling off, once.
        r.dial.lock().await.get_mut("b").unwrap().links = (0..5).map(|_| Instant::now()).collect();
        let alert = r.dialled("b", None).await.unwrap();
        assert!(alert.contains("held off"), "{alert}");
        assert!(r.held("b").await);
        assert!(r.dialled("b", None).await.is_none(), "one alert per hold");
    }
}
