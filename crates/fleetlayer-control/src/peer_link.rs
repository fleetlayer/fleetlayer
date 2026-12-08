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
//! **Its version** (the `peer-link` contract, docs/compatibility.md): the dialler sends `contract` (its offer) in the
//! hello when the acceptor's public `GET /v1/contracts` lists the peer link, or when the two agreed one before; the
//! acceptor answers with `contract` (the version and capabilities) only to a hello that had one, since a plane from
//! before contracts refuses fields it doesn't know. Both are folded into the transcript (`bind_contract`), so a change
//! to either fails the proofs. Each side keeps the pin agreed (`peers.link_pin`: the version, when it was first agreed,
//! and its protections) and checks each handshake against it as a node checks its link (`Contract::check_pin`): once a
//! pin has held for a day, a lower version, a lost protection or a handshake without a contract is refused, so
//! stripping the listing or the offer can't quietly downgrade it; before that, a peer rolled back after an upgrade (a
//! failed health check) still links and the pin follows it down (sc-10369).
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
use fleetlayer_protocol::contract::{Agreed, PIN_SETTLES, Pin};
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
/// After the other plane refused the link or suspended it: an hour, doubling to six, so a peer that dropped this plane
/// doesn't drain its signer's link-proof limit (60 an hour in all).
const REFUSED_MIN: Duration = Duration::from_secs(3600);
const REFUSED_MAX: Duration = Duration::from_secs(6 * 3600);
/// How long one frame may take to go out before the link is taken as dead.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
/// Requests and notices waiting to go out on one link; past this a request is refused at once.
const QUEUE: usize = 64;
/// A request with no answer this long is answered "timed out" here.
const PENDING_TTL: Duration = Duration::from_secs(60);
/// What an unauthenticated dialler is told for every refusal after the hello (the reason is only logged here).
pub(crate) const REFUSED: &str = "refused by the connected fleet";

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

/// A guest being declined, by its plane ID: its link may still carry the parting message.
pub async fn declining_peer(db: &Db, plane_id: &str) -> Option<Peer> {
    let r = sqlx::query(concat!(peer_columns!(), " WHERE state = 'declining' AND plane_id = ?"))
        .bind(plane_id)
        .fetch_optional(db)
        .await
        .ok()
        .flatten()?;
    peer_of(&r)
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

/// Check a card a peer sent, writing nothing: valid now, this peer's, and extending the history pinned for it.
fn check_peer_card(peer: &Peer, signed: &Signed, at: i64) -> Result<plane::Card, String> {
    let card = plane::check_card(signed, at)?;
    if card.id != peer.plane {
        return Err(format!("the card is control plane {}'s, not {}'s", card.id, peer.plane));
    }
    if !plane::extends(&peer.history, &card.history) {
        return Err(format!("{}'s card doesn't extend the key history pinned for it", peer.name));
    }
    Ok(card)
}

/// Keep a card that checked out, once the link's proof has too: a longer history is pinned from now on, and the card
/// replaces the kept one only if it's at least as new (an older genuine card can't be replayed to shorten the expiry).
///
/// The card was checked against the peer's row as read when its handshake or link started, and the pinned history can
/// have moved since (another handshake, an earlier `peer/card` on the same link). So the history is checked again
/// against the row as it is now, and written only if the row hasn't changed in between: a card whose history doesn't
/// extend the pinned one is refused, never pinned because it's longer (the peer link model in
/// `crates/fleetlayer-models`, "the pinned history only ever grows").
pub(crate) async fn keep_card(
    db: &Db,
    peer: &Peer,
    signed: &Signed,
    card: &plane::Card,
    at: i64,
) -> Result<(), String> {
    let kept = serde_json::to_string(signed).map_err(|e| e.to_string())?;
    for _ in 0..5 {
        let pinned: Option<String> =
            sqlx::query_scalar("SELECT history FROM peers WHERE plane_id = ? AND state = 'active'")
                .bind(&peer.plane)
                .fetch_optional(db)
                .await
                .map_err(|e| e.to_string())?;
        // not active (any more): nothing is kept, and the link closes on its next look at the row
        let Some(pinned) = pinned else { return Ok(()) };
        let current: Vec<Signed> = serde_json::from_str(&pinned).map_err(|e| e.to_string())?;
        if !plane::extends(&current, &card.history) {
            return Err(format!("{}'s card doesn't extend the key history pinned for it", peer.name));
        }
        // A card whose history is longer becomes the kept one, as its history is pinned. One with the pinned history
        // replaces the kept card only if it's at least as new; one with an older history (a prefix of the pinned one)
        // never does, so the kept card always carries the pinned history.
        let grew = card.history.len() > current.len();
        let same = !grew && plane::extends(&card.history, &current);
        let history =
            if grew { serde_json::to_string(&card.history).map_err(|e| e.to_string())? } else { pinned.clone() };
        let written = sqlx::query(
            "UPDATE peers SET history = ?1,
                              card = CASE WHEN ?2 THEN ?3
                                          WHEN ?4 AND (json_extract(card, '$.payload.issued') IS NULL
                                                       OR json_extract(card, '$.payload.issued') <= ?5) THEN ?3
                                          ELSE card END,
                              updated_at = ?6 WHERE plane_id = ?7 AND state = 'active' AND history = ?8",
        )
        .bind(&history)
        .bind(grew)
        .bind(&kept)
        .bind(same)
        .bind(card.issued)
        .bind(at)
        .bind(&peer.plane)
        .bind(&pinned)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;
        if written.rows_affected() == 1 {
            return Ok(());
        }
        // the row changed between the read and the write: look again
    }
    Err(format!("{}'s pinned history kept changing", peer.name))
}

/// The expiry of the card kept for a peer.
pub(crate) async fn card_expires(db: &Db, plane_id: &str) -> Option<i64> {
    let card: String = sqlx::query_scalar("SELECT card FROM peers WHERE plane_id = ? AND state = 'active'")
        .bind(plane_id)
        .fetch_optional(db)
        .await
        .ok()??;
    let s: Signed = serde_json::from_str(&card).ok()?;
    s.payload["expires"].as_i64()
}

// ---------------------------------------------------------------- the registry

/// A peer's requests answered at once on one link.
const SERVING: usize = 8;

enum Out {
    Request { method: String, params: Value, reply: oneshot::Sender<Result<Value, String>> },
    Notify { method: String, params: Value },
    Close,
}

struct Handle {
    id: u64,
    since: i64,
    tx: mpsc::Sender<Out>,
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
    /// flap hold on both sides: more than four links in ten minutes holds the peer off for fifteen (dialling it, and
    /// its handshakes here), and says why once.
    async fn register(&self, them: &str, h: Handle) -> Option<String> {
        let mut links = self.links.lock().await;
        if let Some(old) = links.insert(them.to_string(), h) {
            let _ = old.tx.try_send(Out::Close);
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
        if s.links.len() > FLAP_MAX && s.held_until.is_none_or(|h| t >= h) {
            s.held_until = Some(t + FLAP_HOLD);
            return Some(format!("{} links in ten minutes: held off for fifteen minutes", s.links.len()));
        }
        None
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
            let _ = h.tx.try_send(Out::Notify { method: "peer/suspended".into(), params: json!({}) });
            let _ = h.tx.try_send(Out::Close);
        }
    }

    /// Ask the peer `method` over its link, waiting at most `within`.
    pub async fn request(&self, them: &str, method: &str, params: Value, within: Duration) -> Result<Value, String> {
        let (reply, rx) = oneshot::channel();
        {
            let links = self.links.lock().await;
            let h = links.get(them).ok_or("no link to that connected fleet now")?;
            h.tx.try_send(Out::Request { method: method.into(), params, reply })
                .map_err(|_| "the link to that connected fleet is busy or just closed: try again")?;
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

    /// A dial ended. On failure, back off: from a second doubling to five minutes; at least five minutes once this
    /// side's signer had signed; an hour doubling to six when the other plane refused the link or suspended it. Up to
    /// a fifth more at random, so planes that lost their links together don't all dial at once.
    async fn dialled(&self, them: &str, failed: Option<Failed>) {
        let mut d = self.dial.lock().await;
        let s = d.entry(them.to_string()).or_default();
        s.dialling = false;
        let Some(Failed(why, kind)) = failed else { return };
        let t = Instant::now();
        let b = match kind {
            Kind::Refused => s.backoff.filter(|b| *b >= REFUSED_MIN).map_or(REFUSED_MIN, |b| (b * 2).min(REFUSED_MAX)),
            _ => s.backoff.map_or(BACKOFF_MIN, |b| (b * 2).min(BACKOFF_MAX)),
        };
        s.backoff = Some(b);
        let jitter = b.mul_f64(rand::random::<f64>() / 5.0);
        s.next = Some(t + if kind == Kind::AfterProof { b.max(AFTER_PROOF) } else { b } + jitter);
        s.last_error = Some(why);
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
                        "connected fleet {}: it hasn't linked for {} minutes (it dials this control plane)",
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
                    None | Some(Ok(Message::Close(_))) => return Err("the other control plane closed the link".into()),
                    Some(Err(e)) => return Err(e.to_string()),
                    Some(Ok(Message::Text(t))) => return Ok(Frame::Text(t.to_string())),
                    Some(Ok(Message::Binary(b))) => return Ok(Frame::Bin(b.to_vec())),
                    Some(Ok(_)) => continue,
                },
                Wire::Client(c) => match c.next().await {
                    None | Some(Ok(M::Close(_))) => return Err("the other control plane closed the link".into()),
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
            .map_err(|_| "the other control plane took too long".to_string())??
        else {
            return Err("a binary frame during the handshake".into());
        };
        let v: Value = serde_json::from_str(&t).map_err(|e| format!("not an answer: {e}"))?;
        if v["id"] != id {
            return Err("an answer to another request".into());
        }
        if let Some(m) = v["error"]["message"].as_str() {
            return Err(format!("the other control plane refused: {m}"));
        }
        Ok(v["result"].clone())
    }
}

// ---------------------------------------------------------------- the handshake

/// The peer-link pin this plane keeps for this peer (`peers.link_pin`, or a version from before it in
/// `link_contract`, taken as long settled), if a handshake with it has agreed a contract: from then on, a handshake
/// with it must carry one, at that version or later, once the pin has held for a day ([`check_pin`]).
async fn contract_pinned(db: &Db, plane: &str) -> Option<Pin> {
    let row: Option<(Option<String>, Option<i64>)> =
        sqlx::query_as("SELECT link_pin, link_contract FROM peers WHERE plane_id = ? AND state = 'active'")
            .bind(plane)
            .fetch_optional(db)
            .await
            .ok()
            .flatten();
    let (pin, version) = row?;
    if let Some(p) = pin.and_then(|p| serde_json::from_str::<Pin>(&p).ok()) {
        return Some(p);
    }
    let version = u32::try_from(version?).ok()?;
    serde_json::from_value(json!({"version": version, "versionSince": 0})).ok()
}

/// What a handshake agreed (None: the plain one), checked against the pin kept for the peer, as the node checks its link
/// to the control plane (`Contract::check_pin`): a lower version, a lost protection or the plain handshake is refused
/// only once the pin has held for a day, so a peer rolled back soon after an upgrade still links and the pin follows it
/// down. A plain handshake within the day keeps the pin as it was, so the day counts from the first agreement however
/// often it's repeated (sc-10394). `Ok` is the pin to keep once the proofs check out (None: none yet).
fn check_pin(pin: Option<&Pin>, agreed: Option<&Agreed>, name: &str, now: i64) -> Result<Option<Pin>, String> {
    let them = format!("peer {name}");
    match agreed {
        Some(a) => fleetlayer_protocol::contract::get("peer-link")
            .check_pin(pin, a, &them, now)
            .map(Some)
            .map_err(|e| e.trim_end_matches(": refused, as a downgrade").to_string()),
        None => match pin {
            Some(p) if now.saturating_sub(p.version_since) >= PIN_SETTLES => {
                Err(format!("{name} dialled without a contract after agreeing one before"))
            }
            other => Ok(other.cloned()),
        },
    }
}

/// A handshake with a peer that agreed less than it had before: refused, logged as a warning and sent as
/// `peer.downgrade` on `access`, since it's what a man in the middle taking the link down to an older handshake would
/// look like.
async fn downgrade(app: &App, peer: &Peer, what: String) -> String {
    tracing::warn!(peer = %peer.name, "refused a peer link as a downgrade: {what}");
    let why = format!(
        "{what}: refused, as a downgrade (rolled back on purpose? `fleetlayer admin peer unpin {}` lets it link again)",
        peer.name
    );
    alert(app, peer, "peer.downgrade", &why).await;
    why
}

/// Keeps the pin a handshake with this peer agreed (None: the plain handshake, before a pin settled, so none).
async fn pin_contract(db: &Db, plane: &str, pin: Option<&Pin>) -> Result<(), String> {
    let text = pin.map(serde_json::to_string).transpose().map_err(|e| e.to_string())?;
    sqlx::query("UPDATE peers SET link_pin = ?, link_contract = ? WHERE plane_id = ? AND state = 'active'")
        .bind(text)
        .bind(pin.map(|p| i64::from(p.version)))
        .bind(plane)
        .execute(db)
        .await
        .map(|_| ())
        .map_err(|e| format!("recording the peer's link contract: {e}"))
}

/// Forgets the pin kept for a peer (`peer unpin`), for an admin who rolled the peer back on purpose after its pin
/// settled: its next handshake links at whatever it speaks and pins again from then. Logged.
pub async fn unpin(db: &Db, tenant: &str, name: &str, by: &str) -> anyhow::Result<()> {
    let done = sqlx::query(
        "UPDATE peers SET link_pin = NULL, link_contract = NULL WHERE tenant = ? AND name = ? AND state = 'active'",
    )
    .bind(tenant)
    .bind(name)
    .execute(db)
    .await?;
    anyhow::ensure!(done.rows_affected() == 1, "no active peer called {name}");
    crate::peers::log(db, tenant, by, "changed", "peer.unpin", &format!("peer:{name}"), "its link pin was forgotten")
        .await;
    Ok(())
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hello {
    pub protocol: String,
    pub suite: String,
    /// The dialler's plane ID, so a plane that isn't an active peer is refused before anything is signed.
    pub plane: String,
    pub nonce: String,
    pub eph: String,
    pub kem: String,
    /// The dialler's offer for the peer-link contract (docs/compatibility.md), sent only to a plane whose
    /// `/v1/contracts` lists it, or one this side has agreed a contract with before. Folded into the transcript with
    /// the answer (`bind_contract`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract: Option<fleetlayer_protocol::contract::Offer>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HelloAnswer {
    nonce: String,
    eph: String,
    ct: String,
    card: Signed,
    /// The acceptor's answer to the hello's `contract`, only when it had one: a plane from before contracts refuses
    /// fields it doesn't know.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    contract: Option<fleetlayer_protocol::contract::Answer>,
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

/// How a dial failed, for its backoff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Before this side's signer signed anything.
    Before,
    /// After this side's signer signed for it.
    AfterProof,
    /// The other plane refused the link, or suspended it.
    Refused,
}

/// A dial that failed, and how.
struct Failed(String, Kind);

impl<T: Into<String>> From<T> for Failed {
    fn from(e: T) -> Failed {
        let e = e.into();
        let kind = if e.contains(REFUSED) { Kind::Refused } else { Kind::Before };
        Failed(e, kind)
    }
}

/// How a link ended.
enum End {
    /// This side closed it to link again (the hourly handshake): dial again at once.
    Rehandshake,
    /// The other plane suspended it.
    Suspended,
    /// Anything else: dial again after a backoff.
    Other(String),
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
    // The contract handshake with a plane that has said it speaks it, or that agreed one before (then always: a missing
    // listing is no reason to go back to the plain one).
    let pinned = contract_pinned(&app.db, &peer.plane).await;
    let offer = if pinned.is_some()
        || crate::peers::peer_link_versions(address, crate::peers::allow_private()).await.is_some()
    {
        Some(fleetlayer_protocol::contract::get("peer-link").offer())
    } else {
        tracing::warn!(peer = %peer.name, "dialling without a contract: its /v1/contracts doesn't list the peer link");
        None
    };
    let hello = Hello {
        protocol: pl::PROTOCOL.into(),
        suite: pl::SUITE.into(),
        plane: own.id.clone(),
        nonce: b64(&nonce),
        eph: b64(&eph.public()),
        kem: b64(&kem_key),
        contract: offer.clone(),
    };
    let a = wire.ask(1, "peer/hello", serde_json::to_value(&hello).map_err(|e| e.to_string())?).await?;
    let a: HelloAnswer = serde_json::from_value(a).map_err(|e| format!("the other control plane's answer: {e}"))?;
    let theirs = check_peer_card(peer, &a.card, at)?;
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
    let (t, agreed) = match (&offer, &a.contract) {
        (None, None) => (t, None),
        (Some(o), Some(answer)) => {
            let agreed = fleetlayer_protocol::contract::get("peer-link")
                .accept(answer)
                .map_err(|m| m.message("control plane", "peer's control plane"))?;
            (pl::bind_contract(&t, &json!(o), &json!(answer)), Some(agreed))
        }
        (Some(_), None) => {
            return Err("the other control plane answered the contract handshake without a contract".into());
        }
        (None, Some(_)) => return Err("the other control plane answered with a contract it wasn't offered".into()),
    };
    let keep = match check_pin(pinned.as_ref(), agreed.as_ref(), &peer.name, at) {
        Ok(keep) => keep,
        Err(what) => return Err(downgrade(app, peer, what).await.into()),
    };
    let (d2a, a2d) = {
        let x = eph.agree(&eph_a)?;
        let k = kem.decapsulate(&ct)?;
        pl::session_keys(&x, &k, &t)
    };
    // The ephemeral and decapsulation keys go now: nothing after this needs them.
    drop((eph, kem));
    let proof = keys.link_proof(&theirs.id, Role::Dialler, &t).await?;
    let after = |e: String| {
        let kind = if e.contains(REFUSED) { Kind::Refused } else { Kind::AfterProof };
        Failed(e, kind)
    };
    let b = wire.ask(2, "peer/prove", json!({"card": own_signed, "proof": proof})).await.map_err(after)?;
    let b: ProveAnswer =
        serde_json::from_value(b).map_err(|e| after(format!("the other control plane's proof: {e}")))?;
    let kid = pl::check_proof(&theirs, &b.proof, &own.id, Role::Acceptor, &t, now()).map_err(after)?;
    keep_card(&app.db, peer, &a.card, &theirs, now()).await.map_err(after)?;
    pin_contract(&app.db, &peer.plane, keep.as_ref()).await.map_err(after)?;
    let (sealer, opener) = (pl::Sealer::new(&d2a), pl::Opener::new(&a2d));
    match run(app.clone(), keys.clone(), peer.clone(), Role::Dialler, kid, wire, sealer, opener).await {
        End::Rehandshake => Ok(()),
        End::Suspended => Err(Failed(format!("{REFUSED}: it suspended the link"), Kind::Refused)),
        // A link the other side closed counts as a failure, so a peer that closes at once can't make it dial at once.
        End::Other(why) => Err(Failed(why, Kind::AfterProof)),
    }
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
        Ok(Ok((peer, kid, sealer, opener))) => {
            drop(slot);
            run(app, keys, peer, Role::Acceptor, kid, wire, sealer, opener).await;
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
) -> Result<(Peer, String, pl::Sealer, pl::Opener), String> {
    // What the dialler is told: the protocol it got wrong, or one generic refusal (the reason is logged here, so an
    // unauthenticated caller learns nothing about which planes are peers).
    let tell = |detail: String, public: Option<String>| (detail, public.unwrap_or_else(|| REFUSED.to_string()));
    let first = async {
        let h: Hello = serde_json::from_value(params).map_err(|e| tell(format!("peer/hello: {e}"), None))?;
        if h.protocol != pl::PROTOCOL || h.suite != pl::SUITE {
            let m = format!("only {} with {} is spoken here (no classical fallback)", pl::PROTOCOL, pl::SUITE);
            return Err(tell(m.clone(), Some(m)));
        }
        // Before anything is signed or sent: an active peer that joined this plane, not held off.
        let peer = active_peer(&app.db, &h.plane)
            .await
            .ok_or_else(|| tell(format!("{} isn't an active peer of this control plane", h.plane), None))?;
        if peer.dials() {
            return Err(tell(format!("this control plane joined {}, so it dials the link", peer.name), None));
        }
        if app.links.peers.held(&peer.plane).await {
            return Err(tell(format!("{} is held off after too many links", peer.name), None));
        }
        // A peer that agreed a contract before never goes back to the plain handshake (a man in the middle stripping
        // it); one with no version in common is told which side to upgrade.
        let contract = match &h.contract {
            None => None,
            Some(o) => {
                let (a, agreed) = fleetlayer_protocol::contract::get("peer-link").answer(Some(o)).map_err(|m| {
                    let msg = m.message("control plane", "dialling control plane");
                    tell(msg.clone(), Some(msg))
                })?;
                Some((o.clone(), a, agreed))
            }
        };
        let pinned = contract_pinned(&app.db, &peer.plane).await;
        let keep = check_pin(pinned.as_ref(), contract.as_ref().map(|(_, _, a)| a), &peer.name, now());
        let keep = match keep {
            Ok(keep) => keep,
            Err(what) => return Err(tell(downgrade(app, &peer, what).await, None)),
        };
        let (nonce_d, eph_d, kem_d) = (
            unb64_32(&h.nonce, "nonce").map_err(|e| tell(e, None))?,
            unb64_32(&h.eph, "eph").map_err(|e| tell(e, None))?,
            unb64(&h.kem, "kem").map_err(|e| tell(e, None))?,
        );
        let at = now();
        let (own_signed, own) = keys.card(at).map_err(|e| tell(e, None))?;
        let (ct, k) = pl::encapsulate(&kem_d).map_err(|e| tell(e, None))?;
        let eph_a = pl::Ephemeral::generate().map_err(|e| tell(e, None))?;
        let nonce_a = random32().map_err(|e| tell(e, None))?;
        Ok((peer, nonce_d, eph_d, kem_d, own_signed, own, ct, k, eph_a, nonce_a, contract, keep))
    }
    .await;
    let (peer, nonce_d, eph_d, kem_d, own_signed, own, ct, k, eph_a, nonce_a, contract, keep) = match first {
        Ok(v) => v,
        Err((detail, public)) => {
            let _ = wire.send_text(answer(id, Err(public))).await;
            return Err(detail);
        }
    };
    let mut reply = json!({"nonce": b64(&nonce_a), "eph": b64(&eph_a.public()), "ct": b64(&ct), "card": own_signed});
    if let Some((_, answer, _)) = &contract {
        reply["contract"] = json!(answer);
    }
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
        // The card must be the hello's plane's, extending the history pinned for it; nothing is written until the
        // proof checks out too.
        let theirs = check_peer_card(&peer, &p.card, at)?;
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
        let t = match &contract {
            Some((offer, answer, _)) => pl::bind_contract(&t, &json!(offer), &json!(answer)),
            None => t,
        };
        let kid = pl::check_proof(&theirs, &p.proof, &own.id, Role::Dialler, &t, at)?;
        keep_card(&app.db, &peer, &p.card, &theirs, at).await?;
        pin_contract(&app.db, &peer.plane, keep.as_ref()).await?;
        let (d2a, a2d) = {
            let x = eph_a.agree(&eph_d)?;
            pl::session_keys(&x, &k, &t)
        };
        // Only now does this plane's signer sign for the link.
        let proof = keys.link_proof(&theirs.id, Role::Acceptor, &t).await?;
        Ok((kid, proof, d2a, a2d))
    }
    .await;
    match step {
        Ok((kid, proof, d2a, a2d)) => {
            wire.send_text(answer(id2, Ok(json!({"proof": proof})))).await?;
            Ok((peer, kid, pl::Sealer::new(&a2d), pl::Opener::new(&d2a)))
        }
        Err(e) => {
            let _ = wire.send_text(answer(id2, Err(REFUSED.to_string()))).await;
            Err(e)
        }
    }
}

// ---------------------------------------------------------------- the running link

/// What a peer's request asks, answered here: `ping`, and `peer/send` (a message to one of this plane's agents,
/// decided by this side alone, `peer_msgs::receive`).
async fn serve(app: &App, peer: &Peer, method: &str, params: Value) -> Result<Value, String> {
    match method {
        "ping" => Ok(json!({})),
        "peer/send" => crate::peer_msgs::receive(app, peer, params).await,
        _ => Err(format!("{method} isn't taken on a link")),
    }
}

/// Seal `v` and send it, within [`SEND_TIMEOUT`]: a peer that stops reading can't wedge the link.
async fn send(wire: &mut Wire, sealer: &mut pl::Sealer, v: Value) -> Result<(), String> {
    let f = sealer.seal(v.to_string().as_bytes())?;
    tokio::time::timeout(SEND_TIMEOUT, wire.send_bin(f))
        .await
        .map_err(|_| "a frame couldn't go out in time".to_string())?
}

/// Run a link until it closes. `kid` is the key the peer's link proof was signed with: a refreshed card that no
/// longer has it live closes the link.
async fn run(
    app: Arc<App>,
    keys: Arc<dyn PlaneKeys>,
    peer: Peer,
    role: Role,
    kid: String,
    mut wire: Wire,
    mut sealer: pl::Sealer,
    mut opener: pl::Opener,
) -> End {
    let (tx, mut rx) = mpsc::channel::<Out>(QUEUE);
    let id = LINK_IDS.fetch_add(1, Ordering::Relaxed);
    let handle = Handle { id, since: now(), tx };
    if let Some(why) = app.links.peers.register(&peer.plane, handle).await {
        alert(&app, &peer, "peer.flapping", &why).await;
    }
    tracing::info!(peer = %peer.name, role = role.as_str(), "linked to a connected fleet");
    let started = Instant::now();
    let max_age = if role == Role::Dialler { REHANDSHAKE } else { REHANDSHAKE + Duration::from_secs(300) };
    let mut last_heard = Instant::now();
    let mut pending: HashMap<u64, (oneshot::Sender<Result<Value, String>>, Instant)> = HashMap::new();
    let mut next_id: u64 = 1;
    let mut ping = tokio::time::interval(PING);
    let mut check = tokio::time::interval(Duration::from_secs(2));
    let mut sent_card: Option<i64> = None;
    // A peer's requests are answered in tasks of their own (a delivery can take seconds), at most SERVING at once.
    let (answers_tx, mut answers) = mpsc::channel::<Value>(SERVING);
    let serving = std::sync::Arc::new(tokio::sync::Semaphore::new(SERVING));
    let end: End = loop {
        tokio::select! {
            Some(reply) = answers.recv() => {
                if let Err(e) = send(&mut wire, &mut sealer, reply).await { break End::Other(e) }
            }
            out = rx.recv() => {
                let r = match out {
                    Some(Out::Request { method, params, reply }) => {
                        let n = next_id;
                        next_id += 1;
                        pending.insert(n, (reply, Instant::now()));
                        send(&mut wire, &mut sealer, json!({"jsonrpc": "2.0", "id": n, "method": method, "params": params})).await
                    }
                    Some(Out::Notify { method, params }) => {
                        send(&mut wire, &mut sealer, json!({"jsonrpc": "2.0", "method": method, "params": params})).await
                    }
                    Some(Out::Close) | None => break End::Other("closed here".into()),
                };
                if let Err(e) = r { break End::Other(e) }
            }
            f = wire.recv() => {
                let plain = match f {
                    Ok(Frame::Bin(b)) => match opener.open(&b) {
                        Ok(p) => p,
                        Err(e) => break End::Other(e),
                    },
                    Ok(Frame::Text(_)) => break End::Other("a text frame on an encrypted link".into()),
                    Err(e) => break End::Other(e),
                };
                last_heard = Instant::now();
                let Ok(v) = serde_json::from_slice::<Value>(&plain) else { break End::Other("a frame that isn't JSON".into()) };
                if let Some(method) = v["method"].as_str() {
                    match (method, v.get("id").and_then(Value::as_u64)) {
                        ("peer/suspended", None) => break End::Suspended,
                        ("peer/card", None) => {
                            let at = now();
                            let card: Result<Signed, _> = serde_json::from_value(v["params"]["card"].clone());
                            let ok = match card {
                                Ok(c) => match check_peer_card(&peer, &c, at) {
                                    // The key this link was proven with must still be live in the new card.
                                    Ok(checked) => match plane::join::live_key(&checked, &kid, at) {
                                        Ok(_) => keep_card(&app.db, &peer, &c, &checked, at).await,
                                        Err(e) => Err(format!("the key this link was proven with is no longer live: {e}")),
                                    },
                                    Err(e) => Err(e),
                                },
                                Err(e) => Err(e.to_string()),
                            };
                            if let Err(e) = ok { break End::Other(format!("a card that doesn't check out: {e}")) }
                        }
                        ("ping" | "peer/send", Some(n)) => {
                            let answer = move |r: Result<Value, String>| match r {
                                Ok(v) => json!({"jsonrpc": "2.0", "id": n, "result": v}),
                                Err(m) => json!({"jsonrpc": "2.0", "id": n, "error": {"code": -32001, "message": m}}),
                            };
                            let Ok(permit) = serving.clone().try_acquire_owned() else {
                                let busy = answer(Err("busy: try again shortly".into()));
                                if let Err(e) = send(&mut wire, &mut sealer, busy).await { break End::Other(e) }
                                continue;
                            };
                            let (app, peer, tx, method, params) =
                                (app.clone(), peer.clone(), answers_tx.clone(), method.to_string(), v["params"].clone());
                            tokio::spawn(async move {
                                let reply = answer(serve(&app, &peer, &method, params).await);
                                let _ = tx.send(reply).await;
                                drop(permit);
                            });
                        }
                        _ => break End::Other(format!("{method} isn't taken on a link")),
                    }
                } else if let Some(n) = v["id"].as_u64() {
                    if let Some((reply, _)) = pending.remove(&n) {
                        let r = match v["error"]["message"].as_str() {
                            Some(m) => Err(m.to_string()),
                            None => Ok(v["result"].clone()),
                        };
                        let _ = reply.send(r);
                    }
                } else {
                    break End::Other("a frame that's neither a request nor an answer".into());
                }
            }
            _ = ping.tick() => {
                if last_heard.elapsed() > SILENT {
                    break End::Other("nothing heard for 75 seconds".into());
                }
                // Requests nobody answered: answered here.
                let t = Instant::now();
                let late: Vec<u64> = pending.iter().filter(|(_, (_, at))| t.duration_since(*at) > PENDING_TTL).map(|(k, _)| *k).collect();
                for k in late {
                    if let Some((reply, _)) = pending.remove(&k) {
                        let _ = reply.send(Err("the connected fleet didn't answer in time".into()));
                    }
                }
                let n = next_id;
                next_id += 1;
                if let Err(e) = send(&mut wire, &mut sealer, json!({"jsonrpc": "2.0", "id": n, "method": "ping", "params": {}})).await {
                    break End::Other(e);
                }
            }
            _ = check.tick() => {
                if started.elapsed() > max_age {
                    break if role == Role::Dialler { End::Rehandshake } else { End::Other("over an hour old".into()) };
                }
                if active_peer(&app.db, &peer.plane).await.is_none() {
                    let _ = send(&mut wire, &mut sealer, json!({"jsonrpc": "2.0", "method": "peer/suspended", "params": {}})).await;
                    break End::Other("no longer an active peer here".into());
                }
                if card_expires(&app.db, &peer.plane).await.is_none_or(|e| e <= now()) {
                    break End::Other("its card expired".into());
                }
                // This plane's card refreshed: send it.
                if let Ok((signed, card)) = keys.card(now())
                    && sent_card != Some(card.issued)
                {
                    if sent_card.is_some()
                        && let Err(e) = send(&mut wire, &mut sealer, json!({"jsonrpc": "2.0", "method": "peer/card", "params": {"card": signed}})).await
                    {
                        break End::Other(e);
                    }
                    sent_card = Some(card.issued);
                }
            }
        }
    };
    let why = match &end {
        End::Rehandshake => "an hour: linking again".to_string(),
        End::Suspended => "the connected fleet suspended this link".to_string(),
        End::Other(w) => w.clone(),
    };
    tracing::info!(peer = %peer.name, "the link to a connected fleet closed: {why}");
    for (_, (reply, _)) in pending {
        let _ = reply.send(Err("the link closed".into()));
    }
    app.links.peers.unregister(&peer.plane, id).await;
    wire.close().await;
    end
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
                let failed = dial_once(&app, &keys, &peer).await.err();
                if let Some(Failed(e, _)) = &failed {
                    tracing::info!(peer = %peer.name, "linking to a connected fleet failed: {e}");
                }
                app.links.peers.dialled(&peer.plane, failed).await;
            });
        }
    }
}

/// A link problem for the people who watch the plane, on `access`: `peer.flapping` or `peer.downgrade`.
async fn alert(app: &App, peer: &Peer, kind: &str, why: &str) {
    let e = fleetlayer_protocol::ext::Event {
        channel: "access".into(),
        kind: kind.into(),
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

    /// The peer link's pin settles for a day before it's enforced, as the node's does (sc-10369): within the day, a peer
    /// rolled back to a lower version, or to the plain handshake, links and the pin follows it down; after it, refused.
    #[test]
    fn a_peers_pin_settles_for_a_day_before_it_refuses() {
        let agreed = |version: u32| Agreed { version, capabilities: Default::default(), deprecations: vec![] };
        let pin = |version: u32, since: i64| -> Pin {
            serde_json::from_value(json!({"version": version, "versionSince": since})).unwrap()
        };
        let t0 = 1_000_000;
        // The first contract: pinned from now.
        let first = check_pin(None, Some(&agreed(2)), "b", t0).unwrap().unwrap();
        assert_eq!((first.version, first.version_since), (2, t0));
        // Rolled back within the day: links, the pin follows.
        let down = check_pin(Some(&first), Some(&agreed(1)), "b", t0 + PIN_SETTLES - 1).unwrap().unwrap();
        assert_eq!(down.version, 1);
        // A plain handshake within the day links, keeping the pin and when it was first agreed (sc-10394).
        let plain = check_pin(Some(&first), None, "b", t0 + 60).unwrap().unwrap();
        assert_eq!((plain.version, plain.version_since), (2, t0));
        assert_eq!(down.version_since, t0, "a rollback doesn't restart the day either");
        // After the day: refused, naming the peer.
        let e = check_pin(Some(&first), Some(&agreed(1)), "b", t0 + PIN_SETTLES).unwrap_err();
        assert!(e.contains("peer b") && e.contains("now only 1") && !e.ends_with("downgrade"), "{e}");
        let e = check_pin(Some(&first), None, "b", t0 + PIN_SETTLES).unwrap_err();
        assert!(e.contains("without a contract"), "{e}");
        // A pin from before this (only link_contract): long settled.
        assert!(check_pin(Some(&pin(2, 0)), Some(&agreed(1)), "b", t0).is_err());
        // The same version keeps when it was first agreed; no contract and no pin stays none.
        assert_eq!(check_pin(Some(&first), Some(&agreed(2)), "b", t0 + 99).unwrap().unwrap().version_since, t0);
        assert_eq!(check_pin(None, None, "b", t0).unwrap(), None);
    }

    /// `peer unpin` forgets an active peer's pin, so it's dialled as a new one; another peer's stays.
    #[tokio::test]
    async fn unpin_forgets_a_peers_pin() {
        let db = crate::db::open_memory().await.unwrap();
        for (name, plane) in [("b", "fp_b"), ("c", "fp_c")] {
            sqlx::query(
                "INSERT INTO peers (tenant, name, plane_id, role, state, history, card, transcript, created_by,
                                    created_at, updated_at, link_contract)
                 VALUES ('default', ?, ?, 'inviter', 'active', '[]', '{}', '', 'x', 0, 0, 2)",
            )
            .bind(name)
            .bind(plane)
            .execute(&db)
            .await
            .unwrap();
        }
        assert!(contract_pinned(&db, "fp_b").await.is_some());
        unpin(&db, "default", "b", "admin").await.unwrap();
        assert!(contract_pinned(&db, "fp_b").await.is_none());
        assert!(contract_pinned(&db, "fp_c").await.is_some());
        assert!(unpin(&db, "default", "nobody", "admin").await.is_err());
    }

    #[tokio::test]
    async fn dialling_backs_off_with_jitter_and_holds_off_a_flapping_peer() {
        let r = Registry::default();
        assert!(r.dial_due("b").await);
        assert!(!r.dial_due("b").await, "already dialling");
        // A failure after our proof waits at least five minutes.
        r.dialled("b", Some(Failed("timed out".into(), Kind::AfterProof))).await;
        {
            let d = r.dial.lock().await;
            assert!(d["b"].next.unwrap() >= Instant::now() + AFTER_PROOF - Duration::from_secs(1));
            assert_eq!(d["b"].last_error.as_deref(), Some("timed out"));
        }
        assert!(!r.dial_due("b").await, "backing off");
        // Refused by the other plane (or suspended there): an hour, then two.
        r.dialled("b", Some(Failed::from(format!("the other control plane refused: {REFUSED}")))).await;
        assert!(r.dial.lock().await["b"].next.unwrap() >= Instant::now() + REFUSED_MIN - Duration::from_secs(1));
        r.dialled("b", Some(Failed("x".into(), Kind::Refused))).await;
        assert!(r.dial.lock().await["b"].next.unwrap() >= Instant::now() + REFUSED_MIN * 2 - Duration::from_secs(1));
        // More than four links in ten minutes holds the peer off, once, on whichever side counts them.
        let (tx, _rx) = mpsc::channel(1);
        r.dial.lock().await.get_mut("b").unwrap().links = (0..4).map(|_| Instant::now()).collect();
        let alert = r.register("b", Handle { id: 1, since: now(), tx: tx.clone() }).await.unwrap();
        assert!(alert.contains("held off"), "{alert}");
        assert!(r.held("b").await);
        assert!(r.register("b", Handle { id: 2, since: now(), tx }).await.is_none(), "one alert per hold");
    }
}
