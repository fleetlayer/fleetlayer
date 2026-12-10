//! What nodes check the key transparency log with (sc-9497): its checkpoints and leaves, which anyone may read
//! (`GET /v1/key-log/checkpoint`, `GET /v1/key-log/leaves`: a leaf names its record only by a tag, so they show how big
//! the log is and how fast it grows, never whose records it holds), and admins' bindings of the log's key to the plane
//! root (`fleetlayer_plane::key_log`), so a node takes the log's key from an admin's signature rather than from this
//! plane. A node walks every leaf itself and checks each record it takes is its subject's newest (sc-11064).

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use fleetlayer_plane::key_log::Binding;
use fleetlayer_protocol::link as l;
use serde_json::{Value, json};

use crate::App;
use crate::db::Db;
use crate::tlog::Log;

type Refusal = (StatusCode, String);

/// The largest binding body taken.
const MAX_BINDING: usize = 8 * 1024;
/// Bindings posted per minute from one address, and from all of them: the route takes no token.
const POSTS_PER_SOURCE: usize = 10;
const POSTS_PER_MINUTE: usize = 120;
/// Reads of the log per minute from one source (an IPv4 address, or an IPv6 /64), and from one IPv6 /48 (a site
/// that hands out /64s): a node far behind reads a page of 1024 leaves a request. There's no limit on all sources
/// together, so nobody can use it up to stop every node reading the log (nodes keep trusting what they checked for the
/// log's lag when a read fails); [`MAX_SOURCES`] bounds what's counted instead.
const READS_PER_SOURCE: usize = 600;
const READS_PER_SITE: usize = 6_000;
/// The most sources whose reads are counted at once: when it's full, counts from earlier minutes go, and then the
/// tenth of the rest seen least recently (a source dropped so starts its minute again: it takes this many addresses or
/// /64s at once to do that).
const MAX_SOURCES: usize = 100_000;

type Recent = std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, Vec<i64>>>>;
/// Binding posts by time, per source address.
static POSTS: Recent = std::sync::LazyLock::new(Default::default);
/// Reads this minute, per source.
static READS: std::sync::LazyLock<std::sync::Mutex<Counts>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(Counts::new(MAX_SOURCES)));

/// Whether one more binding post from `source` fits the limits.
fn may_post(source: &str, now_ms: i64) -> bool {
    may(&POSTS, (POSTS_PER_SOURCE, POSTS_PER_MINUTE), source, now_ms)
}

/// Whether one more read from `source` fits the limits: those of each of its [`buckets`], no overall limit.
fn may_read(source: &str, now_ms: i64) -> bool {
    READS.lock().unwrap_or_else(|e| e.into_inner()).take(&buckets(source), now_ms)
}

/// What a source's reads are counted under, each with its limit a minute: its IPv4 address; or its IPv6 /64 (one host
/// gets a whole /64) and /48; or the text as it is when it isn't an address.
fn buckets(source: &str) -> Vec<(String, usize)> {
    match source.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V6(v6)) if v6.to_ipv4_mapped().is_none() => {
            let s = v6.segments();
            vec![
                (format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3]), READS_PER_SOURCE),
                (format!("{:x}:{:x}:{:x}::/48", s[0], s[1], s[2]), READS_PER_SITE),
            ]
        }
        Ok(std::net::IpAddr::V6(v6)) => {
            vec![(v6.to_ipv4_mapped().map_or_else(|| source.to_string(), |v4| v4.to_string()), READS_PER_SOURCE)]
        }
        _ => vec![(source.to_string(), READS_PER_SOURCE)],
    }
}

/// Requests counted in fixed one-minute windows, per source: each request costs the same however many are counted.
struct Counts {
    max: usize,
    seen: std::collections::HashMap<String, Count>,
}

#[derive(Clone, Copy)]
struct Count {
    minute: i64,
    n: usize,
    last: i64,
}

impl Counts {
    fn new(max: usize) -> Counts {
        Counts { max, seen: std::collections::HashMap::new() }
    }

    /// Count one request against each of `keys`, when every one of them is under its limit this minute.
    fn take(&mut self, keys: &[(String, usize)], now_ms: i64) -> bool {
        let minute = now_ms.div_euclid(60_000);
        let fresh = keys.iter().filter(|(k, _)| !self.seen.contains_key(k)).count();
        if self.seen.len() + fresh > self.max {
            self.make_room(minute, fresh);
        }
        let over = |k: &String, limit: usize| self.seen.get(k).is_some_and(|c| c.minute == minute && c.n >= limit);
        if keys.iter().any(|(k, limit)| over(k, *limit)) {
            return false;
        }
        for (k, _) in keys {
            let c = self.seen.entry(k.clone()).or_insert(Count { minute, n: 0, last: now_ms });
            if c.minute != minute {
                *c = Count { minute, n: 0, last: now_ms };
            }
            c.n += 1;
            c.last = now_ms;
        }
        true
    }

    /// Room for `fresh` more: drop counts from earlier minutes, then the tenth seen least recently.
    fn make_room(&mut self, minute: i64, fresh: usize) {
        self.seen.retain(|_, c| c.minute == minute);
        if self.seen.len() + fresh <= self.max {
            return;
        }
        let mut lasts: Vec<i64> = self.seen.values().map(|c| c.last).collect();
        let drop = (self.max / 10).max(fresh).min(lasts.len());
        if drop == 0 {
            return;
        }
        let (_, cut, _) = lasts.select_nth_unstable(drop - 1);
        let cut = *cut;
        let mut left = drop;
        self.seen.retain(|_, c| {
            if left > 0 && c.last <= cut {
                left -= 1;
                false
            } else {
                true
            }
        });
    }
}

/// Whether one more request from `source` fits `per_source` and `overall` a minute, counted in `recent`.
fn may(recent: &Recent, (per_source, per_minute): (usize, usize), source: &str, now_ms: i64) -> bool {
    let mut a = recent.lock().unwrap_or_else(|e| e.into_inner());
    a.retain(|_, v| {
        v.retain(|t| now_ms - t < 60_000);
        !v.is_empty()
    });
    let overall: usize = a.values().map(Vec::len).sum();
    if a.get(source).map_or(0, Vec::len) >= per_source || overall >= per_minute {
        return false;
    }
    a.entry(source.to_string()).or_default().push(now_ms);
    true
}

/// A failure on this side, logged here: the routes take no token, so callers get no detail.
fn internal(e: impl std::fmt::Display) -> Refusal {
    tracing::error!("key log read: {e}");
    (StatusCode::INTERNAL_SERVER_ERROR, "the key log couldn't be read here: try again later".into())
}

fn bad(why: impl Into<String>) -> Refusal {
    (StatusCode::BAD_REQUEST, why.into())
}

/// The key log's key, as nodes see it and admins sign it.
fn log_key() -> String {
    crate::key_log::log().verifier().to_string()
}

/// A checkpoint of `log`: the one at `size`, else the latest at least `cosigned` of its witnesses cosigned, else the
/// latest it signed; with its key and the admins' bindings of it.
pub async fn checkpoint_on(
    log: &Log,
    db: &Db,
    cosigned: Option<u64>,
    size: Option<u64>,
) -> Result<l::KeyCheckpoint, Refusal> {
    let signed = log.signed_size(db).await.map_err(internal)?.unwrap_or(0);
    let checkpoint = match (size, cosigned.filter(|c| *c > 0)) {
        (Some(n), _) if n == 0 || n > signed => {
            return Err(bad(format!("the key log has a checkpoint at sizes 1 to {signed}")));
        }
        (Some(n), _) => log.checkpoint(db, n).await.map_err(internal)?,
        (None, Some(c)) => log.latest_witnessed(db, c, signed).await.map_err(internal)?.map(|(_, note)| note),
        (None, None) if signed > 0 => log.checkpoint(db, signed).await.map_err(internal)?,
        (None, None) => None,
    };
    let key = log.verifier().to_string();
    Ok(l::KeyCheckpoint { checkpoint, bindings: bindings_of(db, &key).await.map_err(internal)?, log_key: key })
}

/// The earliest checkpoint of at least `from` leaves that `cosigned` of `log`'s witnesses cosigned, with every
/// cosignature stored for it: when a monitor first seeing a transition block checks its witnesses held the leaves
/// before it before markers existed (sc-11949).
pub async fn earliest_on(log: &Log, db: &Db, cosigned: u64, from: u64) -> Result<l::KeyCheckpoint, Refusal> {
    let checkpoint = log.earliest_witnessed(db, cosigned, from).await.map_err(internal)?.map(|(_, note)| note);
    let key = log.verifier().to_string();
    Ok(l::KeyCheckpoint { checkpoint, bindings: bindings_of(db, &key).await.map_err(internal)?, log_key: key })
}

/// Leaves `from` to `to - 1` of `log`, as everyone reads them: exactly `to - from` (1 to [`l::MAX_KEY_LEAVES`]), all
/// within the latest checkpoint it signed.
pub async fn leaves_on(log: &Log, db: &Db, from: u64, to: u64) -> Result<l::KeyLeaves, Refusal> {
    if to <= from || to - from > l::MAX_KEY_LEAVES {
        return Err(bad(format!("ask for 1 to {} leaves: from < to", l::MAX_KEY_LEAVES)));
    }
    let signed = log.signed_size(db).await.map_err(internal)?.unwrap_or(0);
    if to > signed {
        return Err(bad(format!("the key log's latest checkpoint has {signed} leaves")));
    }
    let rows: Vec<(String, String, String, i64, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT root, kind, subject, record_seq, hash FROM {} WHERE seq > ? AND seq <= ? ORDER BY seq",
        log.tables.rows
    )))
    .bind(i64::try_from(from).map_err(internal)?)
    .bind(i64::try_from(to).map_err(internal)?)
    .fetch_all(db)
    .await
    .map_err(internal)?;
    if rows.len() as u64 != to - from {
        return Err(internal(format!("the key log is missing leaves between {from} and {to}")));
    }
    let leaves = rows
        .into_iter()
        .map(|(root, kind, subject, seq, hash)| {
            let kind = fleetlayer_tlog::key_leaf::Kind::parse(&kind)?;
            let leaf = fleetlayer_tlog::KeyLeaf {
                root,
                kind,
                subject,
                seq: u64::try_from(seq).map_err(|e| e.to_string())?,
                hash,
            };
            let o = leaf.opaque()?;
            Ok(l::KeyLeafWire { tag: o.tag, hash: o.hash })
        })
        .collect::<Result<Vec<_>, String>>()
        .map_err(internal)?;
    Ok(l::KeyLeaves { leaves })
}

#[derive(serde::Deserialize)]
pub struct CheckpointQuery {
    #[serde(default)]
    cosigned: Option<u64>,
    #[serde(default)]
    size: Option<u64>,
    /// With `cosigned`: the earliest checkpoint of at least this many leaves that many witnesses cosigned, in place of
    /// the latest (sc-11949).
    #[serde(default)]
    cosigned_from: Option<u64>,
}

/// `GET /v1/key-log/checkpoint?cosigned=<n>|size=<n>`: [`checkpoint_on`] the plane's key log, or with
/// `cosigned=<n>&cosigned_from=<m>` [`earliest_on`] it. Public: checkpoints, public keys and signatures only.
pub async fn get_checkpoint(
    State(app): State<Arc<App>>,
    parts: axum::http::request::Parts,
    axum::extract::Query(q): axum::extract::Query<CheckpointQuery>,
) -> Result<Json<l::KeyCheckpoint>, Refusal> {
    if !may_read(&crate::node_tokens::source(&parts), crate::db::now_ms()) {
        return Err((StatusCode::TOO_MANY_REQUESTS, "too many key log reads from here: wait a minute".into()));
    }
    if let (Some(from), Some(c)) = (q.cosigned_from, q.cosigned.filter(|c| *c > 0)) {
        return earliest_on(crate::key_log::log(), &app.db, c, from).await.map(Json);
    }
    checkpoint_on(crate::key_log::log(), &app.db, q.cosigned, q.size).await.map(Json)
}

#[derive(serde::Deserialize)]
pub struct LeavesQuery {
    from: u64,
    to: u64,
}

/// `GET /v1/key-log/leaves?from=<a>&to=<b>`: [`leaves_on`] the plane's key log. Public: each leaf is a tag and a hash.
pub async fn get_leaves(
    State(app): State<Arc<App>>,
    parts: axum::http::request::Parts,
    axum::extract::Query(q): axum::extract::Query<LeavesQuery>,
) -> Result<Json<l::KeyLeaves>, Refusal> {
    if !may_read(&crate::node_tokens::source(&parts), crate::db::now_ms()) {
        return Err((StatusCode::TOO_MANY_REQUESTS, "too many key log reads from here: wait a minute".into()));
    }
    leaves_on(crate::key_log::log(), &app.db, q.from, q.to).await.map(Json)
}

/// Every admin's binding of the key log's current key, oldest signer first.
pub async fn bindings(db: &Db) -> anyhow::Result<Vec<Value>> {
    bindings_of(db, &log_key()).await
}

async fn bindings_of(db: &Db, key: &str) -> anyhow::Result<Vec<Value>> {
    let rows: Vec<String> =
        sqlx::query_scalar("SELECT body FROM key_log_bindings WHERE log_key = ? ORDER BY signer LIMIT ?")
            .bind(key)
            .bind(l::MAX_KEY_BINDINGS as i64)
            .fetch_all(db)
            .await?;
    rows.iter().map(|b| serde_json::from_str(b).map_err(Into::into)).collect()
}

/// Take an admin's binding of the key log's key: signed by an admin of the root now, for this plane's root and this
/// log's key, and newer than the one kept from that admin. True when it was stored; false when it's byte for byte the one
/// kept already (an admin who vouches twice in a second, `root init` then `key-log`, signs the same body twice, since
/// Ed25519 signatures are deterministic), which changes nothing and so is no change to audit: anyone can replay a
/// public binding.
pub async fn accept(db: &Db, b: &Binding, now: i64) -> Result<bool, Refusal> {
    let s = crate::plane_root::state(db)
        .await
        .map_err(internal)?
        .ok_or((StatusCode::CONFLICT, "this control plane has no fleet key yet".to_string()))?;
    if !s.admins.contains(&b.signer) {
        return Err((StatusCode::FORBIDDEN, format!("{} isn't one of the root's admins", b.signer.kid)));
    }
    b.check(&s).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    let key = log_key();
    if b.key != key {
        return Err((StatusCode::BAD_REQUEST, format!("that's not this control plane's key log key, which is {key}")));
    }
    if b.at > now + fleetlayer_plane::root::SKEW_SECS {
        return Err((StatusCode::BAD_REQUEST, "that binding is dated in the future".into()));
    }
    let body = serde_json::to_string(b).map_err(internal)?;
    let done = sqlx::query(
        "INSERT INTO key_log_bindings (signer, log_key, body, at) VALUES (?, ?, ?, ?)
         ON CONFLICT (signer) DO UPDATE SET log_key = excluded.log_key, body = excluded.body, at = excluded.at
         WHERE excluded.at > key_log_bindings.at",
    )
    .bind(&b.signer.kid)
    .bind(&b.key)
    .bind(&body)
    .bind(b.at)
    .execute(db)
    .await
    .map_err(internal)?;
    if done.rows_affected() == 1 {
        return Ok(true);
    }
    let kept: Option<String> = sqlx::query_scalar("SELECT body FROM key_log_bindings WHERE signer = ?")
        .bind(&b.signer.kid)
        .fetch_optional(db)
        .await
        .map_err(internal)?;
    if kept.as_deref() == Some(body.as_str()) {
        return Ok(false);
    }
    Err((StatusCode::CONFLICT, "a newer binding from that admin is kept already".into()))
}

/// `GET /.well-known/fleetlayer-key-log`: the key log's key and its admins' bindings. Public, like the root: it holds
/// public keys and signatures only.
pub async fn get(State(app): State<Arc<App>>) -> Result<Json<Value>, Refusal> {
    Ok(Json(json!({"key": log_key(), "bindings": bindings(&app.db).await.map_err(internal)?})))
}

/// `POST /v1/key-log/bindings`: an admin's binding of the key log's key. Needs no token: only an admin's signature
/// counts.
pub async fn post(
    State(app): State<Arc<App>>,
    parts: axum::http::request::Parts,
    body: axum::body::Bytes,
) -> Result<Json<Value>, Refusal> {
    if !may_post(&crate::node_tokens::source(&parts), crate::db::now_ms()) {
        return Err((StatusCode::TOO_MANY_REQUESTS, "too many key log bindings from here: wait a minute".into()));
    }
    if body.len() > MAX_BINDING {
        return Err((StatusCode::PAYLOAD_TOO_LARGE, "a binding is a few kilobytes at most".into()));
    }
    let b: Binding =
        serde_json::from_slice(&body).map_err(|e| (StatusCode::BAD_REQUEST, format!("not a key log binding: {e}")))?;
    if !accept(&app.db, &b, jiff::Timestamp::now().as_second()).await? {
        return Ok(Json(json!({"ok": true})));
    }
    let entry = crate::audit::Entry {
        decision: "changed".into(),
        subject: format!("device:{}", b.signer.kid),
        verb: "key_log.bind".into(),
        target: "key-log".into(),
        reason: format!("the key log's key {} vouched for", b.key),
    };
    if let Err(e) = app.audit.record(&app.db, crate::db::DEFAULT_TENANT, entry).await {
        tracing::warn!("key log binding: stored, but the audit entry wasn't written: {e}");
    }
    Ok(Json(json!({"ok": true})))
}

#[cfg(test)]
#[path = "key_proof_tests.rs"]
mod tests;
