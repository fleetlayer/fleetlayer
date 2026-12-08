//! Adding a device to a person's chain with a typed code (`docs/device-chains.md`, "Add a device";
//! `fleetlayer_plane::enrol`). The plane relays m.sas.v1 messages between a device already on the chain (E) and the
//! new one (N), and decides nothing: N's key goes on the chain only in a link E signs after the person typed the
//! numbers N shows, and N proves that link itself.
//!
//! - `POST /v1/chains/enrolments` (E's device token): `{id, code, expires}`. The code is ten base32 characters, lasts
//!   ten minutes, and a person has at most three open. After two mismatches in a quarter of an hour, add-device waits.
//! - `POST /v1/chains/enrolments/join` (`{code}`, no token): `{id, token, person, handle, expires}` for the first device
//!   to send the code. A second one ends the enrolment for everyone: a code someone else has may be in the wrong hands.
//! - `POST /v1/chains/enrolments/{id}/messages` (E's device token, or N's token): one message, at most twelve in all.
//!   A cancel ends it.
//! - `GET /v1/chains/enrolments/{id}/messages?after=<seq>`: the other side's messages after `seq`, waiting up to 30 s
//!   for one, and how it ended once it has.
//! - `DELETE /v1/chains/enrolments/{id}`: either side ends it (E once its link is on the chain).
//!
//! When it ends (a cancel, a delete, a second join, or ten minutes passing), its messages are deleted: an expired one
//! is ended the next time either side reads it, and a sweep every minute ends and drops the rest, watched by
//! [`problems`] in `/healthz`. Codes are kept only as an HMAC under a key this process makes, so a restart voids the
//! codes waiting.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use fleetlayer_plane::enrol::Message;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use tokio::sync::Notify;

use crate::App;
use crate::chains::{internal, off, refuse};
use crate::db::{self, DEFAULT_TENANT, now_ms};

type Refusal = (StatusCode, String);

/// How long an enrolment lasts, from the code to the link.
const LASTS_MS: i64 = 600_000;
/// How long an ended one is kept (without its messages), for the wait after mismatches.
const KEPT_MS: i64 = 900_000;
/// After this many mismatches within [`KEPT_MS`]…
const MISMATCHES: i64 = 2;
/// …add-device waits this long after the last one.
const WAIT_MS: i64 = 300_000;
/// Open enrolments per person.
const OPEN: i64 = 3;
/// Messages in one enrolment: the eight of a run, and room for a cancel.
const MESSAGES: i64 = 12;
/// Waits for messages in one enrolment: ten minutes of 30 s waits on both sides, with room for retries.
const POLLS: i64 = 120;
/// The largest message: a link with its device, as JSON.
pub const MAX_MESSAGE: usize = 8 * 1024;
/// How long a wait for messages lasts.
const WAIT: Duration = Duration::from_secs(30);
/// Calls per minute from one address, and from its block (a /24, or an IPv6 /48); joins (each a guess at a code) the
/// same. There's no limit across all addresses: a code is 50 random bits, so guessing one live for ten minutes is
/// hopeless at any rate, and a plane-wide budget would let junk joins block real ones.
const CALLS_PER_SOURCE: usize = 120;
const CALLS_PER_BLOCK: usize = 600;
const JOINS_PER_SOURCE: usize = 10;
const JOINS_PER_BLOCK: usize = 30;
/// The most addresses and blocks a limit remembers: past it, the one heard from longest ago is forgotten.
const REMEMBERED: usize = 10_000;
/// How often the sweep runs.
const SWEEP_EVERY: Duration = Duration::from_secs(60);
/// The longest a code's reason may be, as stored and shown.
const MAX_REASON: usize = 300;
/// The prefix of N's token.
const TOKEN_PREFIX: &str = "flen_";

/// What the losing device and the others hear when a code is used twice.
pub const RACED: &str = "someone else used this code: start again from add-device on the device that's already on the \
                         chain, and type the new code only on the device you're adding";
const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// A new code, as shown: `ABCDE-FGHIJ`.
fn new_code() -> String {
    let bytes: [u8; 10] = rand::random();
    let c: String = bytes.iter().map(|b| ALPHABET[usize::from(b & 31)] as char).collect();
    format!("{}-{}", &c[..5], &c[5..])
}

/// The key codes are kept under: made by this process, so a restart voids the codes waiting (each lasts ten minutes).
static CODE_KEY: LazyLock<[u8; 32]> = LazyLock::new(rand::random);

/// A code as kept: HMAC-SHA256 under [`CODE_KEY`], hex.
fn code_hash(normal: &str) -> String {
    let mut m = <Hmac<Sha256> as KeyInit>::new_from_slice(CODE_KEY.as_slice()).expect("HMAC takes any key length");
    m.update(normal.as_bytes());
    hex::encode(m.finalize().into_bytes())
}

/// A code as typed, the way it's hashed: the 10 characters, upper case, without spaces or dashes.
fn normal(code: &str) -> Option<String> {
    let c: String = code.chars().filter(|c| !matches!(c, '-' | ' ')).map(|c| c.to_ascii_uppercase()).collect();
    (c.len() == 10 && c.bytes().all(|b| ALPHABET.contains(&b))).then_some(c)
}

/// Calls in the last minute per address and per block, and joins.
static CALLS: LazyLock<Mutex<HashMap<String, Vec<i64>>>> = LazyLock::new(Default::default);
static JOINS: LazyLock<Mutex<HashMap<String, Vec<i64>>>> = LazyLock::new(Default::default);

/// Count one more from `source` (an address and its block, [`crate::guests::source_keys`]) if both have room: at most
/// `per_source` a minute for the address and `per_block` for its block.
fn fits(map: &Mutex<HashMap<String, Vec<i64>>>, source: &str, per_source: usize, per_block: usize) -> bool {
    let (one, block) = crate::guests::source_keys(source);
    let block = format!("block {block}");
    let now = now_ms();
    let mut m = map.lock().unwrap_or_else(|e| e.into_inner());
    for k in [&one, &block] {
        if let Some(v) = m.get_mut(k) {
            v.retain(|t| now - t < 60_000);
        }
    }
    let count = |m: &HashMap<String, Vec<i64>>, k: &str| m.get(k).map_or(0, Vec::len);
    if count(&m, &one) >= per_source || count(&m, &block) >= per_block {
        return false;
    }
    for k in [one, block] {
        if !m.contains_key(&k) && m.len() >= REMEMBERED {
            m.retain(|_, v| v.last().is_some_and(|t| now - t < 60_000));
            if m.len() >= REMEMBERED {
                let oldest = m.iter().min_by_key(|(_, v)| v.last().copied().unwrap_or(0)).map(|(k, _)| k.clone());
                if let Some(o) = oldest {
                    m.remove(&o);
                }
            }
        }
        m.entry(k).or_default().push(now);
    }
    true
}

fn limited(parts: &Parts) -> Result<String, Refusal> {
    let source = crate::node_tokens::source(parts);
    if !fits(&CALLS, &source, CALLS_PER_SOURCE, CALLS_PER_BLOCK) {
        return Err(refuse(StatusCode::TOO_MANY_REQUESTS, "too many requests from this address: wait a minute"));
    }
    Ok(source)
}

/// One wake-up per enrolment, for the waits.
static WAKE: LazyLock<Mutex<HashMap<String, Arc<Notify>>>> = LazyLock::new(Default::default);

fn wake(id: &str) -> Arc<Notify> {
    WAKE.lock().unwrap_or_else(|e| e.into_inner()).entry(id.to_string()).or_default().clone()
}

/// Every minute: end what has expired and drop what's past keeping.
pub async fn run(app: Arc<App>) {
    loop {
        if let Err((_, e)) = prune(&app).await {
            tracing::warn!("sweeping enrolments: {e}");
        }
        tokio::time::sleep(SWEEP_EVERY).await;
    }
}

/// For `/healthz`: enrolments the sweep should have ended or dropped five minutes ago and hasn't.
pub async fn problems(db: &db::Db) -> Vec<String> {
    let late = now_ms() - 300_000;
    let stuck: Result<i64, _> = sqlx::query_scalar(
        "SELECT COUNT(*) FROM chain_enrolments WHERE (ended_at IS NULL AND expires_at < ?)
         OR COALESCE(ended_at, expires_at) < ?",
    )
    .bind(late)
    .bind(late - KEPT_MS)
    .fetch_one(db)
    .await;
    let stuck = match stuck {
        Ok(n) => n,
        Err(e) => return vec![format!("device enrolments couldn't be checked: {e}")],
    };
    if stuck > 0 { vec![format!("{stuck} device enrolment(s) not swept: is the enrolment sweep running?")] } else { vec![] }
}

/// Drop what's past keeping, and the wake-ups of enrolments that are gone.
async fn prune(app: &App) -> Result<(), Refusal> {
    let now = now_ms();
    let gone: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM chain_enrolments WHERE COALESCE(ended_at, expires_at) < ?",
    )
    .bind(now - KEPT_MS)
    .fetch_all(&app.db)
    .await
    .map_err(internal)?;
    // Expired without an ending: end it, so its messages go.
    let stale: Vec<String> =
        sqlx::query_scalar("SELECT id FROM chain_enrolments WHERE ended_at IS NULL AND expires_at < ?")
            .bind(now)
            .fetch_all(&app.db)
            .await
            .map_err(internal)?;
    for id in stale {
        end_expired(app, &id).await?;
    }
    for id in &gone {
        sqlx::query("DELETE FROM chain_enrolments WHERE id = ?").bind(id).execute(&app.db).await.map_err(internal)?;
        WAKE.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
    }
    Ok(())
}

/// End an enrolment that hasn't ended: how, and why in words; its messages go. False when it had already ended.
async fn end(app: &App, id: &str, outcome: &str, code: &str, reason: &str) -> Result<bool, Refusal> {
    let mut tx = app.db.begin().await.map_err(internal)?;
    let ended = sqlx::query(
        "UPDATE chain_enrolments SET ended_at = ?, outcome = ?, code = ?, reason = ? WHERE id = ? AND ended_at IS NULL",
    )
    .bind(now_ms())
    .bind(outcome)
    .bind(code)
    .bind(reason)
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(internal)?
    .rows_affected()
        == 1;
    sqlx::query("DELETE FROM chain_enrolment_messages WHERE enrolment = ?")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
    tx.commit().await.map_err(internal)?;
    wake(id).notify_waiters();
    Ok(ended)
}

async fn end_expired(app: &App, id: &str) -> Result<bool, Refusal> {
    end(app, id, "expired", "fleetlayer.expired", "the enrolment lapsed after ten minutes: start again").await
}

/// `POST /v1/chains/enrolments`: a new code for the person whose device asks.
pub async fn create(State(app): State<Arc<App>>, parts: Parts) -> Result<Json<Value>, Refusal> {
    off()?;
    limited(&parts)?;
    let d = crate::devices::of(&app, &parts.headers)
        .await?
        .ok_or_else(|| refuse(StatusCode::UNAUTHORIZED, "adding a device starts on one that's signed in"))?;
    prune(&app).await?;
    let now = now_ms();
    let mismatches: Vec<i64> = sqlx::query_scalar(
        "SELECT ended_at FROM chain_enrolments WHERE person = ? AND outcome = 'mismatch' ORDER BY ended_at DESC",
    )
    .bind(&d.person)
    .fetch_all(&app.db)
    .await
    .map_err(internal)?;
    if mismatches.len() as i64 >= MISMATCHES && now - mismatches[0] < WAIT_MS {
        let mins = (WAIT_MS - (now - mismatches[0]) + 59_999) / 60_000;
        return Err(refuse(
            StatusCode::TOO_MANY_REQUESTS,
            format!(
                "the numbers didn't match twice in a row, so adding a device waits {mins} minute(s). If you didn't \
                 type them wrong, someone may be trying to add their own device: check your devices list"
            ),
        ));
    }
    // The count and the insert in one statement, so concurrent requests can't pass the cap together.
    let (id, code) = (db::new_id(), new_code());
    let made = sqlx::query(
        "INSERT INTO chain_enrolments (id, tenant, person, device, code_hash, created_at, expires_at)
         SELECT ?, ?, ?, ?, ?, ?, ? WHERE (SELECT COUNT(*) FROM chain_enrolments
           WHERE person = ? AND ended_at IS NULL AND expires_at >= ?) < ?",
    )
    .bind(&id)
    .bind(DEFAULT_TENANT)
    .bind(&d.person)
    .bind(&d.id)
    .bind(code_hash(&normal(&code).unwrap_or_default()))
    .bind(now)
    .bind(now + LASTS_MS)
    .bind(&d.person)
    .bind(now)
    .bind(OPEN)
    .execute(&app.db)
    .await
    .map_err(internal)?;
    if made.rows_affected() != 1 {
        return Err(refuse(
            StatusCode::TOO_MANY_REQUESTS,
            format!("you have {OPEN} codes waiting: use one, or wait ten minutes for them to lapse"),
        ));
    }
    Ok(Json(json!({"id": id, "code": code, "expires": (now + LASTS_MS) / 1000})))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Join {
    pub code: String,
}

/// `POST /v1/chains/enrolments/join`: the new device's token, for the first device to send the code.
pub async fn join(State(app): State<Arc<App>>, parts: Parts, Json(j): Json<Join>) -> Result<Json<Value>, Refusal> {
    off()?;
    let source = limited(&parts)?;
    if !fits(&JOINS, &source, JOINS_PER_SOURCE, JOINS_PER_BLOCK) {
        return Err(refuse(StatusCode::TOO_MANY_REQUESTS, "too many codes tried: wait a minute"));
    }
    let wrong = || refuse(StatusCode::NOT_FOUND, "that code isn't one waiting here: check it, or start again");
    let code = normal(&j.code).ok_or_else(wrong)?;
    prune(&app).await?;
    let row = sqlx::query(
        "SELECT id, person, new_token_hash IS NOT NULL, ended_at IS NOT NULL, expires_at FROM chain_enrolments
         WHERE code_hash = ?",
    )
    .bind(code_hash(&code))
    .fetch_optional(&app.db)
    .await
    .map_err(internal)?
    .ok_or_else(wrong)?;
    let (id, person, taken, ended, expires): (String, String, bool, bool, i64) =
        (row.get(0), row.get(1), row.get(2), row.get(3), row.get(4));
    if ended || expires < now_ms() {
        return Err(wrong());
    }
    let token = format!("{TOKEN_PREFIX}{}", db::new_secret());
    let claimed = !taken
        && sqlx::query("UPDATE chain_enrolments SET new_token_hash = ? WHERE id = ? AND new_token_hash IS NULL")
            .bind(db::hash(&token))
            .bind(&id)
            .execute(&app.db)
            .await
            .map_err(internal)?
            .rows_affected()
            == 1;
    if !claimed {
        end(&app, &id, "raced", "fleetlayer.raced", RACED).await?;
        return Err(refuse(StatusCode::CONFLICT, RACED));
    }
    let fleet = app.authz.fleet(&app.db).await.map_err(internal)?;
    let handle = fleet.tenant(DEFAULT_TENANT).and_then(|t| t.handles.get(&person).cloned());
    Ok(Json(json!({"id": id, "token": token, "person": person, "handle": handle, "expires": expires / 1000})))
}

/// Which side the request is: `existing` (the device that made the enrolment) or `new` (the token the join gave).
async fn side(app: &App, headers: &HeaderMap, id: &str) -> Result<&'static str, Refusal> {
    let not = || refuse(StatusCode::NOT_FOUND, "there's no such enrolment here");
    let row = sqlx::query("SELECT device, new_token_hash FROM chain_enrolments WHERE id = ?")
        .bind(id)
        .fetch_optional(&app.db)
        .await
        .map_err(internal)?
        .ok_or_else(not)?;
    let (device, new): (String, Option<String>) = (row.get(0), row.get(1));
    let bearer = headers.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "));
    if let Some(t) = bearer.filter(|t| t.starts_with(TOKEN_PREFIX)) {
        return if new.as_deref() == Some(db::hash(t).as_str()) { Ok("new") } else { Err(not()) };
    }
    match crate::devices::of(app, headers).await? {
        Some(d) if d.id == device => Ok("existing"),
        _ => Err(not()),
    }
}

/// Which messages each side sends.
fn sends(side: &str, m: &Message) -> bool {
    match m {
        Message::Start(_) | Message::Proof(_) => side == "new",
        Message::Accept(_) | Message::Link(_) => side == "existing",
        Message::Key(_) | Message::Mac(_) | Message::Cancel(_) => true,
    }
}

/// `POST /v1/chains/enrolments/{id}/messages`: one message from either side, `{seq}`.
pub async fn post(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    parts: Parts,
    body: axum::body::Bytes,
) -> Result<Json<Value>, Refusal> {
    off()?;
    limited(&parts)?;
    let side = side(&app, &parts.headers, &id).await?;
    if body.len() > MAX_MESSAGE {
        return Err(refuse(StatusCode::PAYLOAD_TOO_LARGE, format!("a message is at most {MAX_MESSAGE} bytes")));
    }
    let m: Message = serde_json::from_slice(&body)
        .map_err(|e| refuse(StatusCode::BAD_REQUEST, format!("not an enrolment message: {e}")))?;
    if !sends(side, &m) {
        return Err(refuse(StatusCode::BAD_REQUEST, format!("the {side} device doesn't send that message")));
    }
    let row = sqlx::query("SELECT transaction_id, ended_at IS NOT NULL, expires_at FROM chain_enrolments WHERE id = ?")
        .bind(&id)
        .fetch_one(&app.db)
        .await
        .map_err(internal)?;
    let (txn, ended, expires): (Option<String>, bool, i64) = (row.get(0), row.get(1), row.get(2));
    if !ended && expires < now_ms() {
        end_expired(&app, &id).await?;
    }
    if ended || expires < now_ms() {
        return Err(refuse(StatusCode::GONE, "this enrolment has ended: start again"));
    }
    if let Message::Cancel(c) = &m {
        let fits = |t: &str, n: usize| t.chars().count() <= n && fleetlayer_plane::chain::shown_safely(t);
        if !fits(&c.code, 64) || !fits(&c.reason, MAX_REASON) || c.code.chars().any(char::is_whitespace) {
            return Err(refuse(StatusCode::BAD_REQUEST, format!("a cancel's code is a word, and its reason at most {MAX_REASON} characters")));
        }
    }
    match (&txn, &m) {
        (None, Message::Start(_)) => {}
        (None, _) => return Err(refuse(StatusCode::CONFLICT, "the new device's start comes first")),
        (Some(_), Message::Start(_)) => return Err(refuse(StatusCode::CONFLICT, "this enrolment has its start")),
        (Some(t), m) if t != m.transaction_id() => {
            return Err(refuse(StatusCode::BAD_REQUEST, "that message is for another transaction"));
        }
        _ => {}
    }
    let text = serde_json::to_string(&m).map_err(internal)?;
    let mut tx = app.db.begin().await.map_err(internal)?;
    let counted = sqlx::query(
        "UPDATE chain_enrolments SET messages = messages + 1, transaction_id = COALESCE(transaction_id, ?)
         WHERE id = ? AND messages < ? AND ended_at IS NULL AND (transaction_id IS NULL) = ?",
    )
    .bind(m.transaction_id())
    .bind(&id)
    .bind(MESSAGES)
    .bind(txn.is_none())
    .execute(&mut *tx)
    .await
    .map_err(internal)?;
    if counted.rows_affected() != 1 {
        return Err(refuse(StatusCode::TOO_MANY_REQUESTS, "this enrolment has had all its messages: start again"));
    }
    let seq: i64 = sqlx::query_scalar("SELECT messages FROM chain_enrolments WHERE id = ?")
        .bind(&id)
        .fetch_one(&mut *tx)
        .await
        .map_err(internal)?;
    sqlx::query("INSERT INTO chain_enrolment_messages (enrolment, seq, side, body) VALUES (?, ?, ?, ?)")
        .bind(&id)
        .bind(seq)
        .bind(side)
        .bind(&text)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
    tx.commit().await.map_err(internal)?;
    if let Message::Cancel(c) = &m {
        // The other side reads the ending from the enrolment, since its messages go with it.
        let outcome = if side == "existing" && c.code == "m.mismatched_sas" { "mismatch" } else { "cancelled" };
        end(&app, &id, outcome, &c.code, &c.reason).await?;
    } else {
        wake(&id).notify_waiters();
    }
    Ok(Json(json!({"seq": seq})))
}

#[derive(Debug, Deserialize)]
pub struct After {
    #[serde(default)]
    pub after: i64,
}

/// What a side reads: the other side's messages after `after`, and the ending if there is one.
async fn read(app: &App, id: &str, side: &str, after: i64) -> Result<(Vec<Value>, Option<Value>), Refusal> {
    // An expired one is ended here, so a side never waits on it past its ten minutes.
    let lapsed: Option<bool> =
        sqlx::query_scalar("SELECT ended_at IS NULL AND expires_at < ? FROM chain_enrolments WHERE id = ?")
            .bind(now_ms())
            .bind(id)
            .fetch_optional(&app.db)
            .await
            .map_err(internal)?;
    if lapsed == Some(true) {
        end_expired(app, id).await?;
    }
    let rows = sqlx::query(
        "SELECT seq, body FROM chain_enrolment_messages WHERE enrolment = ? AND side != ? AND seq > ? ORDER BY seq",
    )
    .bind(id)
    .bind(side)
    .bind(after)
    .fetch_all(&app.db)
    .await
    .map_err(internal)?;
    let msgs = rows
        .iter()
        .map(|r| {
            let m: Value = serde_json::from_str(&r.get::<String, _>(1)).map_err(internal)?;
            Ok(json!({"seq": r.get::<i64, _>(0), "message": m}))
        })
        .collect::<Result<Vec<_>, Refusal>>()?;
    let row = sqlx::query("SELECT outcome, code, reason FROM chain_enrolments WHERE id = ?")
        .bind(id)
        .fetch_optional(&app.db)
        .await
        .map_err(internal)?;
    let ended = match row {
        None => Some(json!({"outcome": "expired", "code": "fleetlayer.expired", "reason": "this enrolment is gone"})),
        Some(r) => r.get::<Option<String>, _>(0).map(|o| {
            json!({"outcome": o, "code": r.get::<Option<String>, _>(1), "reason": r.get::<Option<String>, _>(2)})
        }),
    };
    Ok((msgs, ended))
}

/// `GET /v1/chains/enrolments/{id}/messages?after=<seq>`: `{messages: [{seq, message}], ended}`, waiting up to 30 s
/// while there's nothing new.
pub async fn get(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Query(q): Query<After>,
    parts: Parts,
) -> Result<Json<Value>, Refusal> {
    off()?;
    limited(&parts)?;
    let side = side(&app, &parts.headers, &id).await?;
    let counted = sqlx::query("UPDATE chain_enrolments SET polls = polls + 1 WHERE id = ? AND polls < ?")
        .bind(&id)
        .bind(POLLS)
        .execute(&app.db)
        .await
        .map_err(internal)?;
    if counted.rows_affected() != 1 {
        return Err(refuse(StatusCode::TOO_MANY_REQUESTS, "this enrolment has waited too often: start again"));
    }
    let until = tokio::time::Instant::now() + WAIT;
    loop {
        let notify = wake(&id);
        let woken = notify.notified();
        tokio::pin!(woken);
        woken.as_mut().enable();
        let (messages, ended) = read(&app, &id, side, q.after).await?;
        if !messages.is_empty() || ended.is_some() || tokio::time::Instant::now() >= until {
            return Ok(Json(json!({"messages": messages, "ended": ended})));
        }
        let _ = tokio::time::timeout_at(until, woken).await;
    }
}

/// `DELETE /v1/chains/enrolments/{id}`: end it. From E, `done` (its link is on the chain, or it gave up); from N,
/// `cancelled`.
pub async fn delete(State(app): State<Arc<App>>, Path(id): Path<String>, parts: Parts) -> Result<StatusCode, Refusal> {
    off()?;
    limited(&parts)?;
    let side = side(&app, &parts.headers, &id).await?;
    let (outcome, reason) = if side == "existing" {
        ("done", "the device that's on the chain finished: look for the new device on the chain")
    } else {
        ("cancelled", "the new device stopped: start again")
    };
    end(&app, &id, outcome, "fleetlayer.ended", reason).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
#[path = "chain_enrolments_tests.rs"]
mod tests;
