//! Guests (federation stage 3, sc-9183, `docs/connected-fleets.md` "Guests"): a plane joins another through a public
//! door, with no codes, and gets little: it reaches only the agents opened to its door, its messages arrive as outside
//! data under tight caps, and it's gone after 48 hours unless promoted, or after an hour if it says nothing.
//!
//! - **Doors** (`fleetlayer-control peer guests open <door> --message "…" [--pow <bits>]`, `close`): each is described
//!   at `GET /join/<door>` (`{plane, card, address, door, open, message, pow?}`), the address a guest is given as
//!   `https://<host>/join/<door>#<plane ID>`.
//! - **The guest join** at `/v1/peer/guest`, its own path with its own pre-authentication slots (8 at once, 2 from one
//!   address) and five seconds for each step (one deadline, whatever arrives meanwhile), so strangers never take the
//!   link capacity existing peers use:
//!   1. joiner → `peer/guest_join {protocol, door, plane, nonce, card, name, pow?}`. Admission, under one lock: the door
//!      open, the proof of work if the door asks for one, the source's daily allowance (2 a day per address, 4 per
//!      wider block: an IPv6 /64 and /48, an IPv4 address and /24) and its active guests (1 per address, 2 per block,
//!      joins in progress counted), all recorded before any wait; with 20 guests already, the join waits on the
//!      waiting list (50, one per address, `peer/guest_waiting {position}` every 20 seconds, four minutes at most,
//!      holding no join slot). The signer node is checked (no agent sessions, no harness, no agents' Unix user), then
//!      the inviter's signer checks the card and makes its nonce: → `{nonce, card}`.
//!   2. joiner → `peer/guest_prove {proof}`: the door is checked again; the inviter's signer checks the joiner's guest
//!      proof over the transcript it computes itself, signs its own and records a guest; the control plane keeps the
//!      peer (trust `guest`, its door and source, 48 hours): → `{proof}`.
//!
//!   The joining side (`fleetlayer-control peer connect <link>`) checks the plane ID in the link at `/join` and again on
//!   `/v1/peer/guest` (by ID and history, since cards re-sign hourly), lets its own signer check the inviter's proof,
//!   and keeps the inviter (trust `joined`): its agents may write to the inviter's agents they're paired with, and
//!   hear back only from agents they wrote to in the last 24 hours. Then it dials the link as for any peer.
//!
//! Refusals to a guest are fixed codes (`closed`, `pow`, `daily_limit`, `source_limit`, `waiting_list_full`,
//! `waited_too_long`, `refused`), worded by the joining side; why is in the inviter's log, and its audit at most once a
//! minute per door. Nothing a door or a guest sends is ever echoed raw: only our own words, and its text cleaned.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use fleetlayer_plane::guest::{self, Step};
use fleetlayer_plane::join::Role;
use fleetlayer_plane::{self as plane, Signed};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;

use crate::App;
use crate::db::Db;
use crate::peers::{JoinSlot, b64, log, now, unb64_32};
use crate::plane::PlaneKeys;

/// How long a guest lasts unless promoted.
pub const GUEST_SECS: i64 = 48 * 3600;
/// A guest that hasn't sent a message this long after joining is declined.
pub const SILENT_SECS: i64 = 3600;
/// How long each step of a guest join may take.
const STEP: Duration = Duration::from_secs(5);
/// Guests at once; joins past it wait.
pub const MAX_GUESTS: i64 = 20;
/// The waiting list, and how long one join may wait on it (under the five minutes the joiner's signer holds its
/// nonce).
const MAX_WAITING: usize = 50;
const WAIT: Duration = Duration::from_secs(240);
/// Guest joins a day, and guests at once, from one address and from one wider block.
const DAY_PER_SOURCE: i64 = 2;
const DAY_PER_BLOCK: i64 = 4;
const ACTIVE_PER_SOURCE: i64 = 1;
const ACTIVE_PER_BLOCK: i64 = 2;
/// The most work a door may ask for, in leading zero bits.
pub const MAX_POW: u32 = 24;
/// The longest message a door shows.
const MAX_DOOR_MESSAGE: usize = 500;
/// The longest answer read from `/join`.
const MAX_JOIN_BODY: usize = 64 * 1024;

/// Text from outside (a peer's error, a door's message) as one line with control characters escaped, cut short.
pub fn clean(s: &str, max: usize) -> String {
    let one = fleetlayer_protocol::ext::one_line(s);
    let escaped: String =
        one.chars().flat_map(|c| if c.is_control() { c.escape_default().collect() } else { vec![c] }).collect();
    escaped.chars().take(max).collect()
}

// ---------------------------------------------------------------- doors

/// A door as `peer guests list` and `/join` show it.
#[derive(Debug, Clone, serde::Serialize, PartialEq)]
pub struct Door {
    pub door: String,
    pub open: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Leading zero bits of the proof of work a join must bring (0: none).
    pub pow: u32,
}

fn message_ok(message: Option<&str>) -> Result<(), String> {
    match message {
        Some(m)
            if m.len() > MAX_DOOR_MESSAGE
                || m != fleetlayer_protocol::ext::one_line(m)
                || m.chars().any(char::is_control) =>
        {
            Err(format!("a door's message is one line of at most {MAX_DOOR_MESSAGE} bytes"))
        }
        _ => Ok(()),
    }
}

/// Sessions on the signer's node (always the default tenant's, whichever tenant the door is).
async fn signer_sessions(db: &Db, node: &str) -> Result<i64, String> {
    sqlx::query_scalar("SELECT COUNT(*) FROM sessions WHERE tenant = ? AND node = ?")
        .bind(crate::db::DEFAULT_TENANT)
        .bind(node)
        .fetch_one(db)
        .await
        .map_err(|e| e.to_string())
}

const SIGNER_BESIDE_AGENTS: &str = "run the signer as its own Unix user, with its own node, before opening a door to \
                                    guests (docs/plane-identity.md)";

/// The signer's node runs no agent sessions, has no harness to start them, and isn't the same Unix user on the same
/// machine as a node that does: a guest's proofs mustn't come from a key agents can read. Checked when a door opens
/// (sessions only: the CLI can't see live links) and again before every guest join is answered.
pub async fn signer_apart(app: &App, node: &str) -> Result<(), String> {
    if signer_sessions(&app.db, node).await? > 0 {
        return Err(format!("the plane signer's node {node} runs agent sessions: {SIGNER_BESIDE_AGENTS}"));
    }
    let key = (crate::db::DEFAULT_TENANT.to_string(), node.to_string());
    let harnesses = app.links.harnesses.lock().await.clone();
    if harnesses.get(&key).is_some_and(|h| !h.is_empty()) {
        return Err(format!("the plane signer's node {node} can start agent sessions: {SIGNER_BESIDE_AGENTS}"));
    }
    let users = app.links.host_users.lock().await.clone();
    if let Some(mine) = users.get(&key) {
        for ((tenant, other), user) in &users {
            if other == node && tenant == crate::db::DEFAULT_TENANT || user != mine {
                continue;
            }
            let runs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sessions WHERE tenant = ? AND node = ?")
                .bind(tenant)
                .bind(other)
                .fetch_one(&app.db)
                .await
                .unwrap_or(1);
            let starts = harnesses.get(&(tenant.clone(), other.clone())).is_some_and(|h| !h.is_empty());
            if runs > 0 || starts {
                return Err(format!(
                    "the plane signer runs as the same Unix user, on the same machine, as node {other}, which runs \
                     agents: {SIGNER_BESIDE_AGENTS}"
                ));
            }
        }
    }
    Ok(())
}

/// Open a door (or change its message and work). Refused without a plane signer, and on a plane whose signer's node
/// runs agent sessions.
pub async fn open_door(
    db: &Db,
    tenant: &str,
    door: &str,
    message: Option<&str>,
    pow: u32,
    signer_node: Option<&str>,
    by: &str,
) -> Result<(), String> {
    if !guest::door_ok(door) {
        return Err(format!(
            "{door:?}: a door's name is lower-case letters, digits and hyphens, starting with a letter"
        ));
    }
    message_ok(message)?;
    if pow > MAX_POW {
        return Err(format!("--pow is at most {MAX_POW} bits"));
    }
    let node = signer_node.ok_or("this plane has no plane signer: set plane_signer in control.yaml first")?;
    if signer_sessions(db, node).await? > 0 {
        return Err(format!("the plane signer's node {node} runs agent sessions: {SIGNER_BESIDE_AGENTS}"));
    }
    let at = now();
    let r = sqlx::query(
        "INSERT INTO peer_doors (door, tenant, open, message, pow, created_by, created_at, updated_at)
         VALUES (?1, ?2, 1, ?3, ?4, ?5, ?6, ?6)
         ON CONFLICT (door) DO UPDATE SET open = 1, message = excluded.message, pow = excluded.pow,
                                          updated_at = excluded.updated_at
         WHERE peer_doors.tenant = excluded.tenant",
    )
    .bind(door)
    .bind(tenant)
    .bind(message)
    .bind(pow)
    .bind(by)
    .bind(at)
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;
    if r.rows_affected() == 0 {
        return Err(format!("the door {door} is another organisation's"));
    }
    log(db, tenant, by, "changed", "peer.door", &format!("door:{door}"), "opened to guests").await;
    Ok(())
}

/// Close a door: no new guests; those who joined stay.
pub async fn close_door(db: &Db, tenant: &str, door: &str, message: Option<&str>, by: &str) -> Result<(), String> {
    message_ok(message)?;
    let n = sqlx::query(
        "UPDATE peer_doors SET open = 0, message = COALESCE(?, message), updated_at = ? WHERE tenant = ? AND door = ?",
    )
    .bind(message)
    .bind(now())
    .bind(tenant)
    .bind(door)
    .execute(db)
    .await
    .map_err(|e| e.to_string())?
    .rows_affected();
    if n == 0 {
        return Err(format!("no door called {door}"));
    }
    log(db, tenant, by, "changed", "peer.door", &format!("door:{door}"), "closed to new guests").await;
    Ok(())
}

pub async fn doors(db: &Db, tenant: &str) -> Vec<Door> {
    sqlx::query("SELECT door, open, message, pow FROM peer_doors WHERE tenant = ? ORDER BY door")
        .bind(tenant)
        .fetch_all(db)
        .await
        .unwrap_or_default()
        .iter()
        .map(|r| Door { door: r.get(0), open: r.get(1), message: r.get(2), pow: r.get::<i64, _>(3) as u32 })
        .collect()
}

/// A door's tenant, whether it's open, its message and its work.
async fn door(db: &Db, door: &str) -> Option<(String, bool, Option<String>, u32)> {
    sqlx::query("SELECT tenant, open, message, pow FROM peer_doors WHERE door = ?")
        .bind(door)
        .fetch_optional(db)
        .await
        .ok()
        .flatten()
        .map(|r| (r.get(0), r.get(1), r.get(2), r.get::<i64, _>(3) as u32))
}

/// Whether `door` is one of the tenant's doors (for `peer open --to guests:<door>`).
pub async fn door_exists(db: &Db, tenant: &str, name: &str) -> bool {
    door(db, name).await.is_some_and(|(t, _, _, _)| t == tenant)
}

/// The public origin a door's link starts with, from `peer_address` (`wss://<host>/v1/peer` → `https://<host>`).
pub fn door_link_base(peer_address: &str) -> Option<String> {
    let u = url::Url::parse(peer_address).ok()?;
    let scheme = if u.scheme() == "wss" { "https" } else { "http" };
    let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
    Some(format!("{scheme}://{}{port}", u.host_str()?))
}

// ---------------------------------------------------------------- proof of work

/// The door's current challenge: an HMAC of the door and the ten-minute window with the plane's own key.
async fn pow_challenge(db: &Db, door: &str, window: i64) -> String {
    crate::peer_msgs::hmac16(db, format!("guest-pow\u{1f}{door}\u{1f}{window}").as_bytes()).await
}

fn pow_hash(challenge: &str, door: &str, plane: &str, nonce: u64) -> [u8; 32] {
    use sha2::Digest;
    let mut h = sha2::Sha256::new();
    for part in ["fleetlayer-guest-pow/1", challenge, door, plane] {
        h.update(part.as_bytes());
        h.update([0u8]);
    }
    h.update(nonce.to_be_bytes());
    h.finalize().into()
}

fn zero_bits(h: &[u8; 32]) -> u32 {
    let mut n = 0;
    for b in h {
        if *b == 0 {
            n += 8;
        } else {
            return n + b.leading_zeros();
        }
    }
    n
}

/// Find the work a door asks of `plane` (at most [`MAX_POW`] bits).
pub fn solve_pow(challenge: &str, door: &str, plane: &str, bits: u32) -> Option<u64> {
    if bits > MAX_POW {
        return None;
    }
    (0..u64::MAX).find(|n| zero_bits(&pow_hash(challenge, door, plane, *n)) >= bits)
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Pow {
    challenge: String,
    nonce: u64,
}

async fn pow_ok(db: &Db, door: &str, plane: &str, bits: u32, pow: Option<&Pow>) -> bool {
    if bits == 0 {
        return true;
    }
    let Some(p) = pow else { return false };
    let window = now() / 600;
    let fresh = p.challenge == pow_challenge(db, door, window).await
        || p.challenge == pow_challenge(db, door, window - 1).await;
    fresh && zero_bits(&pow_hash(&p.challenge, door, plane, p.nonce)) >= bits
}

/// `GET /join/<door>`: the door, the plane's card and where to join. Public, like `/v1/peer`.
pub async fn get_join(State(app): State<Arc<App>>, Path(name): Path<String>) -> Response {
    let (Some(address), Some(card)) = (crate::peers::peer_address(), crate::plane::own_card(now())) else {
        return (StatusCode::NOT_FOUND, "this plane takes no guests\n").into_response();
    };
    join_answer(&app.db, &name, address, card).await
}

/// What `/join/<door>` answers, for this plane's `peer_address` and current card.
pub async fn join_answer(db: &Db, name: &str, address: &str, (card, checked): (Signed, plane::Card)) -> Response {
    let Some((_, open, message, bits)) = door(db, name).await.filter(|_| guest::door_ok(name)) else {
        return (StatusCode::NOT_FOUND, "no such door\n").into_response();
    };
    let mut body = json!({"plane": checked.id, "card": card, "address": address, "door": name, "open": open,
                          "message": message});
    if bits > 0 {
        body["pow"] = json!({"bits": bits, "challenge": pow_challenge(db, name, now() / 600).await});
    }
    (StatusCode::OK, axum::Json(body)).into_response()
}

// ---------------------------------------------------------------- admission

/// The addresses a guest join is counted against: the address (an IPv6 one by its /64) and its wider block (an IPv6
/// /48, an IPv4 /24).
pub fn source_keys(source: &str) -> (String, String) {
    let v4 = |v: std::net::Ipv4Addr| {
        let o = v.octets();
        (v.to_string(), format!("{}.{}.{}.0/24", o[0], o[1], o[2]))
    };
    match source.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V6(v)) => match v.to_ipv4_mapped() {
            Some(m) => v4(m),
            None => {
                let s = v.segments();
                (
                    format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3]),
                    format!("{:x}:{:x}:{:x}::/48", s[0], s[1], s[2]),
                )
            }
        },
        Ok(std::net::IpAddr::V4(v)) => v4(v),
        Err(_) => (source.to_string(), source.to_string()),
    }
}

/// Held across every admission check and what it records, so concurrent joins can't overshoot a count.
static ADMIT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Joins admitted and not yet finished, by id: (source, block).
static IN_PROGRESS: std::sync::Mutex<Option<HashMap<u64, (String, String)>>> = std::sync::Mutex::new(None);
static IDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// An admitted join, counted as a guest until it ends.
struct Admitted(u64);

impl Admitted {
    fn new(source: &(String, String)) -> Admitted {
        let id = IDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        IN_PROGRESS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(HashMap::new)
            .insert(id, source.clone());
        Admitted(id)
    }
}

impl Drop for Admitted {
    fn drop(&mut self) {
        if let Some(m) = IN_PROGRESS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            m.remove(&self.0);
        }
    }
}

/// Joins in progress: in all, from this address, from its block.
fn in_progress(source: &(String, String)) -> (i64, i64, i64) {
    let g = IN_PROGRESS.lock().unwrap_or_else(|e| e.into_inner());
    let m = g.as_ref();
    let all = m.map_or(0, |m| m.len()) as i64;
    let mine = m.map_or(0, |m| m.values().filter(|(s, _)| *s == source.0).count()) as i64;
    let block = m.map_or(0, |m| m.values().filter(|(_, b)| *b == source.1).count()) as i64;
    (all, mine, block)
}

async fn guests_now(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM peers WHERE trust = 'guest' AND state = 'active'")
        .fetch_one(db)
        .await
        .unwrap_or(i64::MAX)
}

/// A place for the join if there's room (guests and joins in progress under [`MAX_GUESTS`]). Call holding [`ADMIT`].
async fn room(db: &Db, source: &(String, String)) -> Option<Admitted> {
    (guests_now(db).await + in_progress(source).0 < MAX_GUESTS).then(|| Admitted::new(source))
}

/// The source's allowances, checked and its join recorded, holding [`ADMIT`]: its joins today, its active guests and
/// joins in progress, for the address and its block.
async fn take_allowance(db: &Db, source: &(String, String)) -> Result<(), Refusal> {
    let at = now();
    let count = |q: &'static str, key: String, since: i64| async move {
        sqlx::query_scalar::<_, i64>(q).bind(key).bind(since).fetch_one(db).await.unwrap_or(i64::MAX)
    };
    let day = at - 86_400;
    let today =
        count("SELECT COUNT(*) FROM peer_guest_sources WHERE source = ? AND at > ?", source.0.clone(), day).await;
    let today_block =
        count("SELECT COUNT(*) FROM peer_guest_sources WHERE block = ? AND at > ?", source.1.clone(), day).await;
    if today >= DAY_PER_SOURCE || today_block >= DAY_PER_BLOCK {
        return Err(refuse(
            "daily_limit",
            format!("{today} guest joins today from {}, {today_block} from {}", source.0, source.1),
        ));
    }
    let active = |q: &'static str, key: String| async move {
        sqlx::query_scalar::<_, i64>(q).bind(key).fetch_one(db).await.unwrap_or(i64::MAX)
    };
    let (_, mine, block) = in_progress(source);
    let here = active(
        "SELECT COUNT(*) FROM peers WHERE trust = 'guest' AND state = 'active' AND source = ?",
        source.0.clone(),
    )
    .await
        + mine;
    let near =
        active("SELECT COUNT(*) FROM peers WHERE trust = 'guest' AND state = 'active' AND block = ?", source.1.clone())
            .await
            + block;
    if here >= ACTIVE_PER_SOURCE || near >= ACTIVE_PER_BLOCK {
        return Err(refuse("source_limit", format!("{here} guests from {}, {near} from {}", source.0, source.1)));
    }
    sqlx::query("INSERT INTO peer_guest_sources (source, block, at) VALUES (?, ?, ?)")
        .bind(&source.0)
        .bind(&source.1)
        .bind(at)
        .execute(db)
        .await
        .map_err(|e| refuse("refused", e.to_string()))?;
    Ok(())
}

/// One place on the waiting list, first come first served, one per address, given up when dropped.
struct Ticket(u64);

static WAITING: std::sync::Mutex<VecDeque<(u64, String)>> = std::sync::Mutex::new(VecDeque::new());

impl Ticket {
    fn take(source: &str) -> Result<Ticket, Refusal> {
        let mut w = WAITING.lock().unwrap_or_else(|e| e.into_inner());
        if w.len() >= MAX_WAITING {
            return Err(refuse("waiting_list_full", "the waiting list is full"));
        }
        if w.iter().any(|(_, s)| s == source) {
            return Err(refuse("waiting_list_full", format!("{source} is waiting already")));
        }
        let id = IDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        w.push_back((id, source.to_string()));
        Ok(Ticket(id))
    }

    fn position(&self) -> usize {
        let w = WAITING.lock().unwrap_or_else(|e| e.into_inner());
        w.iter().position(|(t, _)| *t == self.0).map_or(0, |p| p + 1)
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        WAITING.lock().unwrap_or_else(|e| e.into_inner()).retain(|(t, _)| *t != self.0);
    }
}

/// Wait on the waiting list, holding no join slot, until there's room and this join is first, saying its place every
/// 20 seconds (the keepalive), for [`WAIT`] at most. Comes back with the join's place and, if it held one, its slot.
async fn wait_turn(
    db: &Db,
    socket: &mut WebSocket,
    slot: &mut Option<JoinSlot>,
    source: &(String, String),
    pool_source: &str,
) -> Result<Admitted, Refusal> {
    let ticket = Ticket::take(&source.0)?;
    let had_slot = slot.take().is_some();
    let started = tokio::time::Instant::now();
    let mut said = None::<tokio::time::Instant>;
    loop {
        if ticket.position() == 1 {
            let _held = ADMIT.lock().await;
            let back = if had_slot { JoinSlot::take_in("guest", pool_source, 8, 2) } else { None };
            if (!had_slot || back.is_some())
                && let Some(a) = room(db, source).await
            {
                *slot = back;
                return Ok(a);
            }
        }
        if started.elapsed() >= WAIT {
            return Err(refuse("waited_too_long", "waited four minutes on the waiting list"));
        }
        if said.is_none_or(|s| s.elapsed() >= Duration::from_secs(20)) {
            let note = json!({"jsonrpc": "2.0", "method": "peer/guest_waiting",
                              "params": {"position": ticket.position()}});
            socket
                .send(Message::Text(note.to_string().into()))
                .await
                .map_err(|_| refuse("refused", "the guest left the waiting list"))?;
            said = Some(tokio::time::Instant::now());
        }
        // A guest that closes while waiting gives its place up at once.
        match tokio::time::timeout(Duration::from_secs(1), socket.recv()).await {
            Err(_) => {}
            Ok(None | Some(Ok(Message::Close(_))) | Some(Err(_))) => {
                return Err(refuse("refused", "the guest left the waiting list"));
            }
            Ok(Some(Ok(_))) => {}
        }
    }
}

// ---------------------------------------------------------------- the inviter's side

/// `GET /v1/peer/guest`: a guest join's WebSocket, in its own slot pool.
pub async fn upgrade(State(app): State<Arc<App>>, parts: axum::http::request::Parts, ws: WebSocketUpgrade) -> Response {
    let (Some(address), Some(_)) = (crate::peers::peer_address(), crate::plane::own_card(now())) else {
        return (StatusCode::NOT_FOUND, "this plane takes no guests\n").into_response();
    };
    let source = crate::node_tokens::source(&parts);
    let keys = source_keys(&source);
    let Some(slot) = JoinSlot::take_in("guest", &keys.0, 8, 2) else {
        return (StatusCode::SERVICE_UNAVAILABLE, "too many guest joins at once: try again in a minute\n")
            .into_response();
    };
    let pk: Arc<dyn PlaneKeys> = Arc::new(crate::plane::Signer(app.clone()));
    ws.max_message_size(64 * 1024)
        .max_frame_size(64 * 1024)
        .on_upgrade(move |socket| async move { accept(app, pk, socket, Some(slot), source, address).await })
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GuestJoin {
    protocol: String,
    door: String,
    plane: String,
    nonce: String,
    card: Signed,
    #[serde(default)]
    name: String,
    #[serde(default)]
    pow: Option<Pow>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GuestProve {
    proof: Signed,
}

/// A refusal sent to a guest: a fixed code, and why, which is only logged.
#[derive(Debug)]
struct Refusal {
    code: &'static str,
    why: String,
}

fn refuse(code: &'static str, why: impl Into<String>) -> Refusal {
    Refusal { code, why: why.into() }
}

fn refusal_text(id: u64, code: &str) -> String {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32001, "message": code}}).to_string()
}

fn result_text(id: u64, v: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "result": v}).to_string()
}

/// The next request, `method`, within one deadline: pings and frames that aren't text don't extend it.
async fn next_rpc(socket: &mut WebSocket, method: &str, within: Duration) -> Result<(u64, Value), Refusal> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Rpc {
        jsonrpc: String,
        id: u64,
        method: String,
        params: Value,
    }
    let deadline = tokio::time::Instant::now() + within;
    let text = loop {
        match tokio::time::timeout_at(deadline, socket.recv()).await {
            Err(_) => return Err(refuse("refused", "the guest took too long")),
            Ok(None | Some(Ok(Message::Close(_)))) => return Err(refuse("refused", "the guest closed the connection")),
            Ok(Some(Err(e))) => return Err(refuse("refused", e.to_string())),
            Ok(Some(Ok(Message::Text(t)))) => break t.to_string(),
            Ok(Some(Ok(_))) => continue,
        }
    };
    let rpc: Rpc = serde_json::from_str(&text).map_err(|_| refuse("refused", "not a request"))?;
    if rpc.jsonrpc != "2.0" || rpc.method != method {
        return Err(refuse("refused", format!("expected {method}")));
    }
    Ok((rpc.id, rpc.params))
}

/// When a door's refusals were last audited: once a minute each, the rest only logged.
static AUDITED: std::sync::Mutex<Option<HashMap<String, std::time::Instant>>> = std::sync::Mutex::new(None);

fn audit_now(door: &str) -> bool {
    let mut g = AUDITED.lock().unwrap_or_else(|e| e.into_inner());
    let m = g.get_or_insert_with(HashMap::new);
    let due = m.get(door).is_none_or(|t| t.elapsed() >= Duration::from_secs(60));
    if due {
        m.insert(door.to_string(), std::time::Instant::now());
    }
    due
}

/// When the signer's guest pool last ran dry here: said on `access` at most once an hour.
static DRY: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

async fn pool_dry(app: &App, tenant: &str) {
    {
        let mut d = DRY.lock().unwrap_or_else(|e| e.into_inner());
        if d.is_some_and(|t| t.elapsed() < Duration::from_secs(3600)) {
            return;
        }
        *d = Some(std::time::Instant::now());
    }
    tracing::warn!("the plane signer's guest-join pool ran dry: guests are refused until the hour turns");
    let e = fleetlayer_protocol::ext::Event {
        channel: "access".into(),
        kind: "peer.guest_pool_dry".into(),
        subject: None,
        at: jiff::Timestamp::now(),
        dedupe_key: None,
        summary: "the plane signer's guest-join pool ran dry: guests are refused until the hour turns".into(),
        body: json!({}),
    };
    let _ = crate::route::publish(app, tenant, e, "fleetlayer peers").await;
}

/// A local name for a guest: `guest-<the name it asked for>` when that's free, else from its plane ID.
async fn guest_name(db: &Db, tenant: &str, asked: &str, plane_id: &str) -> Result<String, String> {
    let short: String = plane_id.trim_start_matches("fp_").chars().take(8).collect::<String>().to_ascii_lowercase();
    let mut tries = vec![];
    if !asked.is_empty() && asked.len() <= 34 {
        tries.push(format!("guest-{asked}"));
    }
    tries.push(format!("guest-{short}"));
    for n in 2..10 {
        tries.push(format!("guest-{short}-{n}"));
    }
    for name in tries {
        if crate::peers::valid_name(&name).is_ok() && !crate::peers::name_taken(db, tenant, &name).await.unwrap_or(true)
        {
            return Ok(name);
        }
    }
    Err("no free name for the guest".into())
}

/// Whatever dialled `/v1/peer/guest`: a guest join, or nothing usable.
pub async fn accept(
    app: Arc<App>,
    keys: Arc<dyn PlaneKeys>,
    mut socket: WebSocket,
    slot: Option<JoinSlot>,
    source: String,
    address: &str,
) {
    let mut seen: Option<(String, String)> = None;
    let mut slot = slot;
    let r = inviter(&app, keys.as_ref(), &mut socket, &mut slot, &source, address, &mut seen).await;
    drop(slot);
    if let Err((id, f)) = r {
        if let Some(id) = id {
            let _ = socket.send(Message::Text(refusal_text(id, f.code).into())).await;
        }
        let why = clean(&format!("{}: {}", f.code, f.why), 300);
        // Audited against the door once a guest named one, at most once a minute each; the rest is only logged.
        match &seen {
            Some((tenant, door)) if audit_now(door) => {
                log(&app.db, tenant, "guest", "denied", "peer.guest", &format!("door:{door}"), &why).await;
            }
            _ => tracing::info!("a guest join at /v1/peer/guest stopped: {why}"),
        }
    }
    let _ = socket.send(Message::Close(None)).await;
}

async fn door_open(db: &Db, name: &str) -> Result<(), Refusal> {
    match door(db, name).await {
        Some((_, true, _, _)) => Ok(()),
        _ => Err(refuse("closed", "the door is closed")),
    }
}

async fn inviter(
    app: &App,
    keys: &dyn PlaneKeys,
    socket: &mut WebSocket,
    slot: &mut Option<JoinSlot>,
    source: &str,
    address: &str,
    seen: &mut Option<(String, String)>,
) -> Result<(), (Option<u64>, Refusal)> {
    let db = &app.db;
    let sources = source_keys(source);
    let (id, p) = next_rpc(socket, "peer/guest_join", STEP).await.map_err(|f| (None, f))?;
    let fail = |f: Refusal| (Some(id), f);
    let j: GuestJoin = serde_json::from_value(p).map_err(|_| fail(refuse("refused", "guest_join isn't one")))?;
    if j.protocol != guest::PROTOCOL {
        return Err(fail(refuse("refused", "a protocol not spoken here")));
    }
    if !guest::door_ok(&j.door) || !guest::name_ok(&j.name) {
        return Err(fail(refuse("refused", "a door or name that isn't one")));
    }
    let Some((tenant, open, _, bits)) = door(db, &j.door).await else {
        return Err(fail(refuse("closed", "no such door")));
    };
    *seen = Some((tenant.clone(), j.door.clone()));
    if !open {
        return Err(fail(refuse("closed", "the door is closed")));
    }
    if !pow_ok(db, &j.door, &j.plane, bits, j.pow.as_ref()).await {
        return Err(fail(refuse("pow", "no proof of work, or not enough")));
    }
    let at = now();
    let theirs = guest::check_stranger_card(&j.card, at).map_err(|e| fail(refuse("refused", e)))?;
    if theirs.id != j.plane {
        return Err(fail(refuse("refused", "the card isn't the plane named")));
    }
    let (_, own) = keys.card(at).map_err(|e| fail(refuse("refused", e)))?;
    if theirs.id == own.id {
        return Err(fail(refuse("refused", "a plane can't be its own guest")));
    }
    if crate::peers::already_peer(db, &theirs.id).await.map_err(|e| fail(refuse("refused", e)))? {
        return Err(fail(refuse("refused", format!("plane {} is a peer here already", theirs.id))));
    }
    // The allowance is spent as the join is admitted, before any wait.
    let admitted = {
        let _held = ADMIT.lock().await;
        take_allowance(db, &sources).await.map_err(fail)?;
        room(db, &sources).await
    };
    let _admitted = match admitted {
        Some(a) => a,
        None => wait_turn(db, socket, slot, &sources, &sources.0).await.map_err(fail)?,
    };
    door_open(db, &j.door).await.map_err(fail)?;
    if let Some(node) = crate::plane::signer_node() {
        signer_apart(app, &node).await.map_err(|e| fail(refuse("closed", e)))?;
    }
    let door_address = guest::door_address(address, &j.door);
    let answer = keys
        .guest(Step::Answer {
            peer: theirs.id.clone(),
            door: door_address.clone(),
            name: j.name.clone(),
            peer_card: j.card.clone(),
            peer_nonce: j.nonce.clone(),
        })
        .await
        .map_err(|e| fail(refuse("refused", format!("the plane signer: {e}"))))?;
    let (own_card, nonce_i) = (answer["card"].clone(), answer["nonce"].as_str().unwrap_or_default().to_string());
    let own_signed: Signed = serde_json::from_value(own_card.clone())
        .map_err(|_| fail(refuse("refused", "the plane signer's card isn't one")))?;
    socket
        .send(Message::Text(result_text(id, json!({"nonce": nonce_i, "card": own_card})).into()))
        .await
        .map_err(|e| fail(refuse("refused", e.to_string())))?;

    let (id, p) = next_rpc(socket, "peer/guest_prove", STEP).await.map_err(|f| (None, f))?;
    let fail = |f: Refusal| (Some(id), f);
    let g: GuestProve = serde_json::from_value(p).map_err(|_| fail(refuse("refused", "guest_prove isn't one")))?;
    door_open(db, &j.door).await.map_err(fail)?;
    let done = match keys.guest(Step::Finish { peer: theirs.id.clone(), proof: g.proof }).await {
        Ok(d) => d,
        Err(e) => {
            if e.contains("guest pool is dry") {
                pool_dry(app, &tenant).await;
            }
            return Err(fail(refuse("refused", format!("the plane signer: {e}"))));
        }
    };
    let proof = done["proof"].clone();
    let t = guest::transcript(
        &door_address,
        &own.id,
        &theirs.id,
        &unb64_32(&nonce_i, "nonce").map_err(|e| fail(refuse("refused", e)))?,
        &unb64_32(&j.nonce, "nonce").map_err(|e| fail(refuse("refused", e)))?,
        &own_signed,
        &j.card,
        &j.name,
    );
    let kept = match guest_name(db, &tenant, &j.name, &theirs.id).await {
        Ok(name) => {
            let row = Row_ { tenant: &tenant, name: &name, trust: "guest", door: &j.door, source: Some(&sources) };
            keep(db, &row, Role::Inviter, &j.card, &theirs, &t, None, "guest").await
        }
        Err(e) => Err(e),
    };
    if let Err(e) = kept {
        // Our own failure: the signer's entry goes with no tombstone, so the guest can try again.
        let _ = keys.forget_guest(&theirs.id, false).await;
        return Err(fail(refuse("refused", e)));
    }
    socket
        .send(Message::Text(result_text(id, json!({"proof": proof})).into()))
        .await
        .map_err(|e| fail(refuse("refused", e.to_string())))?;
    Ok(())
}

/// Where a kept guest row goes and what it says.
struct Row_<'a> {
    tenant: &'a str,
    name: &'a str,
    trust: &'a str,
    door: &'a str,
    source: Option<&'a (String, String)>,
}

/// Keep a peer a guest join made: active at once, gone after [`GUEST_SECS`].
#[allow(clippy::too_many_arguments)]
async fn keep(
    db: &Db,
    row: &Row_<'_>,
    role: Role,
    card: &Signed,
    checked: &plane::Card,
    transcript: &[u8; 32],
    address: Option<&str>,
    by: &str,
) -> Result<(), String> {
    let at = now();
    sqlx::query(
        "INSERT INTO peers (tenant, name, plane_id, role, state, history, card, transcript, address, created_by,
                            created_at, updated_at, expires_at, trust, door, source, block)
         VALUES (?, ?, ?, ?, 'active', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(row.tenant)
    .bind(row.name)
    .bind(&checked.id)
    .bind(role.as_str())
    .bind(serde_json::to_string(&checked.history).map_err(|e| e.to_string())?)
    .bind(serde_json::to_string(card).map_err(|e| e.to_string())?)
    .bind(b64(transcript))
    .bind(address)
    .bind(by)
    .bind(at)
    .bind(at)
    .bind(at + GUEST_SECS)
    .bind(row.trust)
    .bind(row.door)
    .bind(row.source.map(|s| s.0.as_str()))
    .bind(row.source.map(|s| s.1.as_str()))
    .execute(db)
    .await
    .map_err(|e| {
        if e.to_string().contains("UNIQUE") {
            format!("plane {} is already a peer here, or {} is taken", checked.id, row.name)
        } else {
            e.to_string()
        }
    })?;
    let what = if row.trust == "guest" {
        format!("{} joined as a guest at door {}", checked.id, row.door)
    } else {
        format!("joined {} as a guest", checked.id)
    };
    log(db, row.tenant, by, "changed", "peer.guest", &format!("peer:{}", row.name), &what).await;
    Ok(())
}

// ---------------------------------------------------------------- the joining side

/// A door's link: `https://<host>/join/<door>#<plane ID>` → (the URL to fetch, its host, the door, the plane ID).
pub fn parse_link(link: &str, allow_private: bool) -> Result<(String, String, String, String), String> {
    let (base, plane_id) = link.trim().split_once('#').ok_or(
        "a door's link ends with #<plane ID> (https://fleet.example.com/join/<door>#fp_…): ask for the whole link",
    )?;
    if !plane_id.starts_with("fp_") || plane_id.len() > 64 || !plane_id[3..].chars().all(|c| c.is_ascii_alphanumeric())
    {
        return Err("the link's #<plane ID> isn't a plane ID".into());
    }
    let url = url::Url::parse(base).map_err(|_| "that isn't a link".to_string())?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if url.scheme() != "https" && !(url.scheme() == "http" && local && allow_private) {
        return Err("a door's link is https://".into());
    }
    let host = url.host_str().ok_or("the link has no host")?.to_ascii_lowercase();
    let door = url
        .path()
        .strip_prefix("/join/")
        .filter(|d| guest::door_ok(d))
        .ok_or("a door's link is https://<host>/join/<door>#<plane ID>")?
        .to_string();
    Ok((base.to_string(), host, door, plane_id.to_string()))
}

/// Fetch `/join/<door>`: no redirects, every address of its host checked (private ones only when allowed), the
/// connection made to the checked address, the answer read up to 64 KiB. Errors are our own words.
async fn fetch_door(url: &str, allow_private: bool) -> Result<Value, String> {
    let u = url::Url::parse(url).map_err(|e| e.to_string())?;
    let host = u.host_str().ok_or("no host")?.trim_matches(['[', ']']).to_string();
    let port = u.port_or_known_default().ok_or("no port")?;
    let addrs: Vec<std::net::SocketAddr> =
        tokio::net::lookup_host((host.as_str(), port)).await.map_err(|e| format!("looking up {host}: {e}"))?.collect();
    let first = *addrs.first().ok_or_else(|| format!("{host} has no address"))?;
    if !allow_private && addrs.iter().any(|a| crate::peers::private(a.ip())) {
        return Err(format!(
            "{host} is on loopback or a private network: set peer_private_addresses: true in control.yaml to allow it"
        ));
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .resolve(&host, first)
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;
    let mut res = client.get(url).send().await.map_err(|_| format!("{host} didn't answer at {url}"))?;
    if res.status() == reqwest::StatusCode::NOT_FOUND {
        return Err(format!("{host} has no door there, or takes no guests"));
    }
    if !res.status().is_success() {
        return Err(format!("{url} answered {}", res.status().as_u16()));
    }
    let mut body = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(|_| format!("{host} stopped answering"))? {
        body.extend_from_slice(&chunk);
        if body.len() > MAX_JOIN_BODY {
            return Err(format!("{url}'s answer is over 64 KiB"));
        }
    }
    serde_json::from_slice(&body).map_err(|_| format!("{url}'s answer isn't a door"))
}

/// The other plane's card on `/v1/peer/guest` is the one `/join` showed: the same plane, one history extending the
/// other (cards re-sign hourly, and a key may have been added between).
fn same_plane(a: &plane::Card, b: &plane::Card) -> bool {
    let (short, long) = if a.history.len() <= b.history.len() { (a, b) } else { (b, a) };
    a.id == b.id && long.history.starts_with(&short.history)
}

/// What a closed door says, framed in our words, its message cleaned and cut to 200 characters.
fn closed_text(host: &str, plane_id: &str, message: Option<&str>) -> String {
    let short: String = plane_id.chars().take(10).collect();
    let head = format!("The connected fleet at {host} (plane {short}…) isn't taking guests now.");
    match message.map(|m| clean(m, 200)).filter(|m| !m.is_empty()) {
        Some(m) => format!("{head} Its message: {m:?}"),
        None => head,
    }
}

fn refusal_words(code: &str) -> &'static str {
    match code {
        "closed" => "the door is closed to guests now",
        "pow" => "the proof of work wasn't accepted: try again",
        "daily_limit" => "this address has made its guest joins for today: try again tomorrow",
        "source_limit" => "a guest from this address is joined already",
        "waiting_list_full" => "its waiting list is full: try again later",
        "waited_too_long" => "the wait for a guest place ran out: try again later",
        _ => "it refused the guest join",
    }
}

/// Join the plane behind a door's link as a guest, calling it `name` here and asking to be called `ask_as` there.
#[allow(clippy::too_many_arguments)]
pub async fn connect(
    db: &Db,
    keys: &dyn PlaneKeys,
    tenant: &str,
    link: &str,
    name: Option<&str>,
    ask_as: &str,
    allow_private: bool,
    by: &str,
) -> Result<(String, String), String> {
    let (url, host, door_name, plane_id) = parse_link(link, allow_private)?;
    let name = name.unwrap_or(&door_name).to_string();
    crate::peers::valid_name(&name)?;
    if !guest::name_ok(ask_as) {
        return Err("--guest-name is lower-case letters, digits and hyphens, at most 40".into());
    }
    if crate::peers::name_taken(db, tenant, &name).await.map_err(|e| e.to_string())? {
        return Err(format!("a peer or a node is already called {name}: pick another with --name"));
    }
    let r = connect_inner(db, keys, tenant, &url, &host, &door_name, &plane_id, &name, ask_as, allow_private, by).await;
    if let Err(e) = &r {
        log(db, tenant, by, "denied", "peer.connect", &format!("peer:{name}"), &clean(e, 300)).await;
    }
    r.map(|plane| (name, plane))
}

#[allow(clippy::too_many_arguments)]
async fn connect_inner(
    db: &Db,
    keys: &dyn PlaneKeys,
    tenant: &str,
    url: &str,
    host: &str,
    door_name: &str,
    plane_id: &str,
    name: &str,
    ask_as: &str,
    allow_private: bool,
    by: &str,
) -> Result<String, String> {
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message as M;
    let at = now();
    let (_, own) = keys.card(at)?;
    if plane_id == own.id {
        return Err("that door is this plane's own".into());
    }
    if crate::peers::already_peer(db, plane_id).await? {
        return Err(format!("plane {plane_id} is already a peer here"));
    }
    let d = fetch_door(url, allow_private).await?;
    let shown: Signed = serde_json::from_value(d["card"].clone()).map_err(|_| format!("{url} shows no card"))?;
    let shown = guest::check_stranger_card(&shown, at).map_err(|_| format!("{url}'s card doesn't check out"))?;
    if shown.id != plane_id || d["plane"] != plane_id {
        return Err(format!("{host}'s door is another plane than the link names ({plane_id}): refused"));
    }
    if d["door"] != door_name {
        return Err(format!("{url} describes another door"));
    }
    if d["open"] != true {
        return Err(closed_text(host, plane_id, d["message"].as_str()));
    }
    let address = d["address"].as_str().ok_or_else(|| format!("{url} gives no address"))?.to_string();
    let same_origin = url::Url::parse(&address).ok().and_then(|a| a.host_str().map(str::to_ascii_lowercase));
    if !plane::join::address_ok(&address) || same_origin.as_deref() != Some(host) {
        return Err(format!("{url} gives an address that isn't wss:// on {host}"));
    }
    // The door's proof of work, tied to its challenge, the door and this plane.
    let pow = match d.get("pow").filter(|p| !p.is_null()) {
        None => None,
        Some(p) => {
            let bits = p["bits"].as_u64().unwrap_or(u64::MAX);
            let challenge = p["challenge"].as_str().unwrap_or_default().to_string();
            if bits > u64::from(MAX_POW) || challenge.is_empty() || challenge.len() > 64 {
                return Err(format!("{url} asks for more work than a door may"));
            }
            let (c, door, me) = (challenge.clone(), door_name.to_string(), own.id.clone());
            let nonce = tokio::task::spawn_blocking(move || solve_pow(&c, &door, &me, bits as u32))
                .await
                .map_err(|e| e.to_string())?
                .ok_or("no proof of work found")?;
            Some(Pow { challenge, nonce })
        }
    };
    let door_address = guest::door_address(&address, door_name);

    let begun = keys
        .guest(Step::Begin { peer: plane_id.to_string(), door: door_address.clone(), name: ask_as.to_string() })
        .await?;
    let nonce_j = begun["nonce"].as_str().ok_or("the plane signer gave no nonce")?.to_string();
    let own_signed: Signed =
        serde_json::from_value(begun["card"].clone()).map_err(|_| "the plane signer gave no card".to_string())?;
    let mut ws = tokio::time::timeout(
        Duration::from_secs(15),
        crate::peers::dial_peer(&format!("{}/guest", address.trim_end_matches('/')), allow_private),
    )
    .await
    .map_err(|_| format!("{address} didn't answer"))?
    .map_err(|e| clean(&e, 300))?;

    async fn call<S>(ws: &mut S, id: u64, method: &str, params: Value) -> Result<Value, String>
    where
        S: futures::Sink<M> + futures::Stream<Item = Result<M, tokio_tungstenite::tungstenite::Error>> + Unpin,
        <S as futures::Sink<M>>::Error: std::fmt::Display,
    {
        let req = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
        ws.send(M::Text(req.into())).await.map_err(|e| clean(&e.to_string(), 300))?;
        // Waiting-list notes come every 20 seconds; anything else must answer within the step.
        loop {
            let m = tokio::time::timeout(Duration::from_secs(30), ws.next())
                .await
                .map_err(|_| "the other plane took too long".to_string())?
                .ok_or("the other plane closed the connection")?
                .map_err(|e| clean(&e.to_string(), 300))?;
            let M::Text(t) = m else {
                if matches!(m, M::Close(_)) {
                    return Err("the other plane closed the connection".into());
                }
                continue;
            };
            let v: Value = serde_json::from_str(&t).map_err(|_| "the other plane's answer isn't JSON".to_string())?;
            if v["method"] == "peer/guest_waiting" {
                tracing::info!(
                    "waiting for a guest place, number {} in line",
                    v["params"]["position"].as_u64().unwrap_or(0)
                );
                continue;
            }
            if v["id"] != id {
                return Err("an answer to another request".into());
            }
            if let Some(code) = v["error"]["message"].as_str() {
                return Err(format!("the other plane refused: {}", refusal_words(code)));
            }
            return Ok(v["result"].clone());
        }
    }

    let params = json!({"protocol": guest::PROTOCOL, "door": door_name, "plane": own.id, "nonce": nonce_j,
                        "card": own_signed, "name": ask_as, "pow": pow});
    let a = tokio::time::timeout(WAIT + Duration::from_secs(30), call(&mut ws, 1, "peer/guest_join", params))
        .await
        .map_err(|_| "the waiting list took too long".to_string())??;
    let their_signed: Signed =
        serde_json::from_value(a["card"].clone()).map_err(|_| "the other plane sent no card".to_string())?;
    let theirs = guest::check_stranger_card(&their_signed, now())
        .map_err(|_| "the other plane's card doesn't check out".to_string())?;
    if !same_plane(&theirs, &shown) {
        return Err(format!("the plane on {address} isn't the one {url} showed: refused"));
    }
    let nonce_i = a["nonce"].as_str().ok_or("the other plane gave no nonce")?.to_string();
    let proved = keys
        .guest(Step::Prove { peer: plane_id.to_string(), peer_card: their_signed.clone(), peer_nonce: nonce_i.clone() })
        .await?;
    let b = call(&mut ws, 2, "peer/guest_prove", json!({"proof": proved["proof"]})).await?;
    let _ = ws.close(None).await;
    let proof: Signed =
        serde_json::from_value(b["proof"].clone()).map_err(|_| "the other plane sent no proof".to_string())?;
    keys.guest(Step::Done { peer: plane_id.to_string(), proof }).await?;
    let t = guest::transcript(
        &door_address,
        plane_id,
        &own.id,
        &unb64_32(&nonce_i, "nonce")?,
        &unb64_32(&nonce_j, "nonce")?,
        &their_signed,
        &own_signed,
        ask_as,
    );
    let row = Row_ { tenant, name, trust: "joined", door: door_name, source: None };
    if let Err(e) = keep(db, &row, Role::Joiner, &their_signed, &theirs, &t, Some(&address), by).await {
        // Our own failure: the signer's `joined` entry goes too, with no tombstone.
        let _ = keys.forget_guest(plane_id, false).await;
        return Err(e);
    }
    Ok(plane_id.to_string())
}

/// `POST /v1/peers/connect` (admin token): `{link, name?, guest_name?, tenant?}` → `{name, plane}`. `fleetlayer-control
/// peer connect` calls it, since only the running server can reach the plane's signer.
pub async fn post_connect(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<Value>,
) -> Result<axum::Json<Value>, (StatusCode, String)> {
    match crate::api::scope_of(&app, &headers).await {
        Some(crate::api::Scope::Admin) => {}
        Some(_) => return Err((StatusCode::FORBIDDEN, "an admin token is needed".into())),
        None => return Err((StatusCode::UNAUTHORIZED, "an admin token is needed".into())),
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        link: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        guest_name: Option<String>,
        #[serde(default)]
        tenant: Option<String>,
    }
    let b: Body = serde_json::from_value(body).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    let tenant = crate::people::tenant_or_first(&app.db, b.tenant.as_deref())
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?
        .id;
    let keys = crate::plane::Signer(app.clone());
    let ask_as = b.guest_name.unwrap_or_default();
    let (name, plane) = connect(
        &app.db,
        &keys,
        &tenant,
        &b.link,
        b.name.as_deref(),
        &ask_as,
        crate::peers::allow_private(),
        "admin token",
    )
    .await
    .map_err(|e| (StatusCode::CONFLICT, e))?;
    Ok(axum::Json(json!({"name": name, "plane": plane})))
}

// ---------------------------------------------------------------- lifetimes

/// Guests and planes joined as guests past their 48 hours are removed (audited). Each signer ends its own entry on its
/// own clock.
pub async fn expire(db: &Db, at: i64) -> anyhow::Result<()> {
    let gone = sqlx::query(
        "UPDATE peers SET state = 'removed', updated_at = ?1
         WHERE state IN ('active', 'suspended') AND trust IN ('guest', 'joined') AND expires_at <= ?1
         RETURNING tenant, name",
    )
    .bind(at)
    .fetch_all(db)
    .await?;
    for r in gone {
        let (tenant, name): (String, String) = (r.get(0), r.get(1));
        log(
            db,
            &tenant,
            "fleetlayer",
            "changed",
            "peer.expired",
            &format!("peer:{name}"),
            "its 48 hours as a guest ended",
        )
        .await;
    }
    sqlx::query("DELETE FROM peer_guest_sources WHERE at < ?").bind(at - 86_400).execute(db).await?;
    Ok(())
}

/// Guests that haven't sent a message within an hour of joining are declined (removed, audited); the next
/// [`forget_removed`] tells the signer.
pub async fn decline_silent(db: &Db, at: i64) -> anyhow::Result<Vec<String>> {
    let gone = sqlx::query(
        "UPDATE peers SET state = 'removed', updated_at = ?1
         WHERE state = 'active' AND trust = 'guest' AND created_at <= ?2
           AND NOT EXISTS (SELECT 1 FROM peer_counts c WHERE c.plane = peers.plane_id AND c.dir = 'in')
         RETURNING tenant, name",
    )
    .bind(at)
    .bind(at - SILENT_SECS)
    .fetch_all(db)
    .await?;
    let mut names = vec![];
    for r in gone {
        let (tenant, name): (String, String) = (r.get(0), r.get(1));
        log(db, &tenant, "fleetlayer", "changed", "peer.declined", &format!("peer:{name}"), "silent for an hour").await;
        names.push(name);
    }
    if !names.is_empty() {
        crate::peer_msgs::reconcile(db).await;
    }
    Ok(names)
}

/// Removed guests and planes joined as guests (declined, removed by an admin, expired) are forgotten on the signer,
/// once each, keeping its day-long tombstone. Best effort: one the signer has no entry for any more is done too.
pub async fn forget_removed(db: &Db, keys: &dyn PlaneKeys) {
    let planes: Vec<String> = sqlx::query_scalar(
        "SELECT plane_id FROM peers WHERE state = 'removed' AND trust IN ('guest', 'joined') AND signer_forgotten IS NULL",
    )
    .fetch_all(db)
    .await
    .unwrap_or_default();
    for plane in planes {
        let done = match keys.forget_guest(&plane, true).await {
            Ok(()) => true,
            Err(e) => e.contains("isn't on this signer's list") || e.contains("isn't a guest"),
        };
        if done {
            let _ = sqlx::query("UPDATE peers SET signer_forgotten = ? WHERE plane_id = ? AND state = 'removed'")
                .bind(now())
                .bind(&plane)
                .execute(db)
                .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::peers::tests::{TestKeys, app};

    /// An inviting plane serving `/join/<door>` and `/v1/peer/guest` on a loopback port: its link's base.
    async fn listen(app: Arc<App>, keys: Arc<TestKeys>) -> String {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let address: &'static str = Box::leak(format!("ws://127.0.0.1:{port}/v1/peer").into_boxed_str());
        let (a2, k2) = (app.clone(), keys.clone());
        let router = axum::Router::new()
            .route(
                "/join/{door}",
                axum::routing::get(move |Path(name): Path<String>| {
                    let (app, keys) = (a2.clone(), k2.clone());
                    async move { join_answer(&app.db, &name, address, keys.card(now()).unwrap()).await }
                }),
            )
            .route(
                "/v1/peer/guest",
                axum::routing::get(move |ws: WebSocketUpgrade| {
                    let (app, keys) = (app.clone(), keys.clone() as Arc<dyn PlaneKeys>);
                    async move { ws.on_upgrade(move |s| accept(app, keys, s, None, "2001:db8:1:2::9".into(), address)) }
                }),
            );
        tokio::spawn(async move { axum::serve(l, router).await });
        format!("http://127.0.0.1:{port}")
    }

    async fn count(db: &Db, q: &'static str) -> i64 {
        sqlx::query_scalar(q).fetch_one(db).await.unwrap()
    }

    /// A guest join between two planes over real HTTP and WebSocket, with the door's proof of work: a closed door says
    /// so in our words; an open one makes a guest on the inviter (its door, 48 hours) and a `joined` peer on the
    /// joiner, each recorded by its own signer; a link naming another plane is refused before anything is signed; one
    /// address has one guest at a time and two joins a day; a silent guest is declined after an hour and forgotten on
    /// the signer; a removed `joined` peer is forgotten on the joiner's signer.
    #[tokio::test]
    async fn a_plane_joins_by_a_door_as_a_guest_with_no_codes() {
        let (a, b) = (app().await, app().await);
        let (ka, kb) = (TestKeys::new(), TestKeys::new());
        let t = crate::db::DEFAULT_TENANT;
        let base = listen(a.clone(), ka.clone()).await;
        let link = format!("{base}/join/cigen#{}", ka.id());

        // No door yet, then a closed one with its message.
        let e = connect(&b.db, kb.as_ref(), t, &link, None, "amber", true, "admin").await.unwrap_err();
        assert!(e.contains("no door"), "{e}");
        open_door(&a.db, t, "cigen", Some("Back on Monday"), 8, Some("signer"), "admin").await.unwrap();
        close_door(&a.db, t, "cigen", None, "admin").await.unwrap();
        let e = connect(&b.db, kb.as_ref(), t, &link, None, "amber", true, "admin").await.unwrap_err();
        assert!(e.contains("isn't taking guests now. Its message: \"Back on Monday\""), "{e}");

        // A link naming another plane is refused before either signer does anything.
        open_door(&a.db, t, "cigen", None, 8, Some("signer"), "admin").await.unwrap();
        let wrong = format!("{base}/join/cigen#{}", TestKeys::new().id());
        let e = connect(&b.db, kb.as_ref(), t, &wrong, None, "amber", true, "admin").await.unwrap_err();
        assert!(e.contains("refused"), "{e}");
        assert!(ka.guests.lock().unwrap().is_empty() && kb.guests.lock().unwrap().is_empty());

        let (name, plane) = connect(&b.db, kb.as_ref(), t, &link, None, "amber", true, "admin").await.unwrap();
        assert_eq!((name.as_str(), plane.as_str()), ("cigen", ka.id().as_str()));
        let la = crate::peers::list(&a.db, t, false).await.unwrap();
        let lb = crate::peers::list(&b.db, t, false).await.unwrap();
        assert_eq!(
            (la[0].name.as_str(), la[0].trust.as_str(), la[0].door.as_deref(), la[0].state.as_str()),
            ("guest-amber", "guest", Some("cigen"), "active")
        );
        assert!(la[0].expires.unwrap() > now() + GUEST_SECS - 60);
        assert_eq!((lb[0].trust.as_str(), lb[0].role.as_str()), ("joined", "joiner"));
        let addr: Option<String> = sqlx::query_scalar("SELECT address FROM peers").fetch_one(&b.db).await.unwrap();
        assert_eq!(addr.as_deref(), Some(format!("{}/v1/peer", base.replace("http", "ws")).as_str()));
        let src: (String, String) = sqlx::query_as("SELECT source, block FROM peers").fetch_one(&a.db).await.unwrap();
        assert_eq!(src, ("2001:db8:1:2::/64".to_string(), "2001:db8:1::/48".to_string()));
        // Each signer recorded its side, and both transcripts agree.
        assert_eq!(ka.guests.lock().unwrap().as_slice(), [(kb.id(), Role::Inviter)]);
        assert_eq!(kb.guests.lock().unwrap().as_slice(), [(ka.id(), Role::Joiner)]);
        let ta: String = sqlx::query_scalar("SELECT transcript FROM peers").fetch_one(&a.db).await.unwrap();
        let tb: String = sqlx::query_scalar("SELECT transcript FROM peers").fetch_one(&b.db).await.unwrap();
        assert_eq!(ta, tb);

        // Joined already: refused here before dialling.
        let e = connect(&b.db, kb.as_ref(), t, &link, Some("again"), "", true, "admin").await.unwrap_err();
        assert!(e.contains("already a peer"), "{e}");
        // One guest at a time from an address: a second plane from it is refused, and that costs it no allowance.
        let (c, kc) = (app().await, TestKeys::new());
        let e = connect(&c.db, kc.as_ref(), t, &link, None, "", true, "admin").await.unwrap_err();
        assert!(e.contains("a guest from this address is joined already"), "{e}");
        assert_eq!(count(&a.db, "SELECT COUNT(*) FROM peer_guest_sources").await, 1);

        // Silent for an hour: declined, and forgotten on the signer once.
        assert!(decline_silent(&a.db, now()).await.unwrap().is_empty(), "not yet");
        assert_eq!(decline_silent(&a.db, now() + SILENT_SECS).await.unwrap(), ["guest-amber"]);
        forget_removed(&a.db, ka.as_ref()).await;
        assert!(ka.guests.lock().unwrap().is_empty());
        assert_eq!(count(&a.db, "SELECT COUNT(*) FROM peers WHERE signer_forgotten IS NOT NULL").await, 1);

        // Its place is free: a second plane joins from the address, then a third is past the day's two.
        connect(&c.db, kc.as_ref(), t, &link, None, "", true, "admin").await.unwrap();
        sqlx::query("UPDATE peers SET state = 'removed' WHERE trust = 'guest'").execute(&a.db).await.unwrap();
        let (d, kd) = (app().await, TestKeys::new());
        let e = connect(&d.db, kd.as_ref(), t, &link, None, "", true, "admin").await.unwrap_err();
        assert!(e.contains("guest joins for today"), "{e}");

        // An admin removes the joined peer on b: its signer forgets it too.
        crate::peers::set_state(&b.db, t, "cigen", "removed", None, "admin").await.unwrap();
        forget_removed(&b.db, kb.as_ref()).await;
        assert!(kb.guests.lock().unwrap().is_empty());

        // 48 hours on, joined planes are gone.
        expire(&c.db, now() + GUEST_SECS).await.unwrap();
        assert!(crate::peers::list(&c.db, t, false).await.unwrap().is_empty());
    }

    /// A guest that pings every second can't hold its slot past the step's deadline.
    #[tokio::test]
    async fn pings_dont_extend_a_step() {
        use futures::SinkExt;
        let a = app().await;
        let ka = TestKeys::new();
        let base = listen(a.clone(), ka).await;
        let (mut ws, _) =
            tokio_tungstenite::connect_async(format!("{}/v1/peer/guest", base.replace("http", "ws"))).await.unwrap();
        use futures::StreamExt;
        use tokio_tungstenite::tungstenite::Message as M;
        let started = std::time::Instant::now();
        while started.elapsed() < Duration::from_secs(15) {
            if ws.send(M::Ping(vec![1].into())).await.is_err() {
                break;
            }
            if let Ok(None | Some(Err(_)) | Some(Ok(M::Close(_)))) =
                tokio::time::timeout(Duration::from_secs(1), ws.next()).await
            {
                break;
            }
        }
        assert!(started.elapsed() < Duration::from_secs(12), "closed after the five-second step");
    }

    #[tokio::test]
    async fn doors_links_sources_and_work() {
        let a = app().await;
        let t = crate::db::DEFAULT_TENANT;
        assert!(open_door(&a.db, t, "Cigen", None, 0, Some("s"), "admin").await.unwrap_err().contains("lower-case"));
        assert!(open_door(&a.db, t, "cigen", None, 0, None, "admin").await.unwrap_err().contains("no plane signer"));
        assert!(open_door(&a.db, t, "cigen", Some("a\nb"), 0, Some("s"), "admin").await.is_err());
        assert!(open_door(&a.db, t, "cigen", None, MAX_POW + 1, Some("s"), "admin").await.is_err());
        // The signer's node is the default tenant's, whichever tenant opens the door.
        sqlx::query("INSERT INTO sessions (tenant, node, session_id, data, updated_at) VALUES (?, 's', 'x', '{}', 0)")
            .bind(t)
            .execute(&a.db)
            .await
            .unwrap();
        let e = open_door(&a.db, "other", "cigen", None, 0, Some("s"), "admin").await.unwrap_err();
        assert!(e.contains("runs agent sessions"), "{e}");
        assert!(signer_apart(&a, "s").await.is_err());
        // A signer node with a harness, or the same Unix user as a node that runs agents, is refused at each join.
        let key = |n: &str| (t.to_string(), n.to_string());
        a.links.harnesses.lock().await.insert(key("h"), vec![fleetlayer_protocol::link::HarnessInfo::default()]);
        assert!(signer_apart(&a, "h").await.unwrap_err().contains("can start agent sessions"));
        a.links.host_users.lock().await.insert(key("q"), "same".into());
        a.links.host_users.lock().await.insert(key("h"), "same".into());
        a.links.host_users.lock().await.insert(key("s"), "same".into());
        assert!(signer_apart(&a, "q").await.unwrap_err().contains("same Unix user"));
        a.links.host_users.lock().await.insert(key("q"), "apart".into());
        assert!(signer_apart(&a, "q").await.is_ok());

        assert!(close_door(&a.db, t, "nope", None, "admin").await.is_err());
        let (_, host, door, plane) = parse_link("https://Fleet.Example.com/join/cigen#fp_abc", false).unwrap();
        assert_eq!((host.as_str(), door.as_str(), plane.as_str()), ("fleet.example.com", "cigen", "fp_abc"));
        assert!(parse_link("https://fleet.example.com/join/cigen", false).unwrap_err().contains("#<plane ID>"));
        assert!(parse_link("http://fleet.example.com/join/cigen#fp_abc", true).is_err());
        assert!(parse_link("http://127.0.0.1:9/join/cigen#fp_abc", false).is_err());
        assert_eq!(door_link_base("wss://fleet.example.com/v1/peer").as_deref(), Some("https://fleet.example.com"));
        assert_eq!(source_keys("2001:db8:1:2:3:4:5:6"), ("2001:db8:1:2::/64".into(), "2001:db8:1::/48".into()));
        assert_eq!(source_keys("203.0.113.9"), ("203.0.113.9".into(), "203.0.113.0/24".into()));
        let short = closed_text(
            "fleet.example.com",
            "fp_abcdefghijkl",
            Some(&format!("hi\u{1b}]52;c;x\u{7}{}", "x".repeat(300))),
        );
        assert!(
            short.starts_with("The connected fleet at fleet.example.com (plane fp_abcdefg…) isn't taking guests now.")
        );
        assert!(!short.contains('\u{1b}') && !short.contains('\u{7}') && short.len() < 330, "{short}");
        assert!(!clean("a\u{1b}[2Jb\u{9b}c", 100).chars().any(char::is_control));

        // Work: found, checked for this plane and door and the current challenge only.
        open_door(&a.db, "other", "work", None, 8, Some("none"), "admin").await.unwrap();
        let challenge = pow_challenge(&a.db, "work", now() / 600).await;
        let nonce = solve_pow(&challenge, "work", "fp_me", 8).unwrap();
        let good = Pow { challenge: challenge.clone(), nonce };
        assert!(pow_ok(&a.db, "work", "fp_me", 8, Some(&good)).await);
        assert!(!pow_ok(&a.db, "work", "fp_me", 8, None).await);
        let stale = Pow { challenge: pow_challenge(&a.db, "work", now() / 600 - 2).await, nonce };
        assert!(!pow_ok(&a.db, "work", "fp_me", 8, Some(&stale)).await);
        assert!(pow_ok(&a.db, "work", "fp_me", 0, None).await);

        // The waiting list keeps order, one per address, and gives places up when dropped.
        let (t1, t2) = (Ticket::take("x1").unwrap(), Ticket::take("x2").unwrap());
        assert!(Ticket::take("x1").is_err());
        assert_eq!((t1.position(), t2.position()), (1, 2));
        drop(t1);
        assert_eq!(t2.position(), 1);
    }
}
