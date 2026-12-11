//! The push relay. It holds the Apple and Google push keys for the phone apps, so no control plane
//! has to. A phone registers its push token here and gets a handle, which it gives only to its own control plane;
//! the plane sends pushes to the handle, sealed to a key the phone made, so the relay, Apple and Google see only that
//! something arrived for the phone.
//!
//! - **The handle is the permission.** There are no sender accounts: whoever holds a handle can send that one phone
//!   sealed pushes, and nothing else. The relay keeps only its hash, and a raw push token is never accepted.
//! - **Nearly stateless.** One SQLite table of registrations; rate limits in memory.

pub mod apns;
pub mod config;
pub mod fcm;
pub mod health;
pub mod limits;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{ConnectInfo, Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{post, put};
use axum::{Json, Router};
use base64::Engine;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;

/// The longest sealed push accepted, in base64 characters: with Apple's own fields it stays under its 4096 bytes.
pub const MAX_SEALED: usize = 3600;
/// The longest collapse ID (Apple's limit).
pub const MAX_COLLAPSE: usize = 64;
/// Registrations unused for this long are removed.
const STALE_SECS: i64 = 180 * 24 * 3600;

/// One push on its way: `sealed` is the age file in base64, or none for the health check's silent push.
#[derive(Debug, Clone)]
pub struct Push {
    pub sealed: Option<String>,
    pub collapse: Option<String>,
    pub urgent: bool,
    /// Shows nothing: the app opens it in the background (`POST /v1/badge`, the icon's badge).
    pub silent: bool,
}

/// The collapse ID of every badge update: a phone keeps only the newest.
pub const BADGE_COLLAPSE: &str = "badge";

#[derive(Debug)]
pub enum Outcome {
    Sent,
    /// The token is no longer valid: the registration is removed.
    Gone,
    Failed(Blame, String),
}

/// Whose failure a send's is, for `/healthz`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Blame {
    /// This one phone's (its own rate limit, a token Google says belongs to another sender): health doesn't mind.
    Phone,
    /// Apple's or Google's side, or the way there (unreachable, a 5xx, a request it wouldn't take).
    Provider,
    /// Apple or Google refused the relay itself: its key, its account or its rights.
    Relay,
}

/// A registration, as delivery needs it.
#[derive(Debug, Clone)]
pub struct Device {
    pub app: String,
    pub platform: String,
    pub token: String,
}

#[async_trait::async_trait]
pub trait Deliver: Send + Sync {
    /// Which platforms `app` can be pushed on.
    fn platforms(&self, app: &str) -> Vec<&'static str>;
    async fn deliver(&self, device: &Device, push: &Push) -> Outcome;
}

/// Apple and Google, for the apps in the config.
pub struct Stores {
    apns: HashMap<String, apns::Apns>,
    fcm: HashMap<String, fcm::Fcm>,
}

impl Stores {
    pub fn new(c: &config::Config) -> anyhow::Result<Stores> {
        let http = reqwest::Client::builder().timeout(Duration::from_secs(20)).build()?;
        let mut s = Stores { apns: HashMap::new(), fcm: HashMap::new() };
        for (id, app) in &c.apps {
            if let Some(a) = &app.apns {
                s.apns.insert(id.clone(), apns::Apns::new(http.clone(), id, a, app.fallback.clone())?);
            }
            if let Some(f) = &app.fcm {
                s.fcm.insert(id.clone(), fcm::Fcm::new(http.clone(), f)?);
            }
        }
        Ok(s)
    }
}

#[async_trait::async_trait]
impl Deliver for Stores {
    fn platforms(&self, app: &str) -> Vec<&'static str> {
        let mut p = Vec::new();
        if self.apns.contains_key(app) {
            p.extend(["apns", "apns-sandbox"]);
        }
        if self.fcm.contains_key(app) {
            p.push("fcm");
        }
        p
    }

    async fn deliver(&self, d: &Device, push: &Push) -> Outcome {
        match d.platform.as_str() {
            "apns" | "apns-sandbox" => match self.apns.get(&d.app) {
                Some(a) => a.send(d.platform == "apns-sandbox", &d.token, push).await,
                None => Outcome::Gone,
            },
            "fcm" => match self.fcm.get(&d.app) {
                Some(f) => f.send(&d.token, push).await,
                None => Outcome::Gone,
            },
            _ => Outcome::Gone,
        }
    }
}

pub struct Relay {
    pub db: SqlitePool,
    pub deliver: Box<dyn Deliver>,
    pub pushes: limits::Buckets,
    pub registrations: limits::Buckets,
    pub client_address_header: Option<String>,
    /// The health check: its token's hash and the test phones' handles.
    pub check: Option<(String, Vec<String>)>,
    /// Recent sends, for `/healthz`.
    pub health: std::sync::Mutex<health::Health>,
}

impl Relay {
    pub fn new(db: SqlitePool, deliver: Box<dyn Deliver>, c: &config::Config) -> anyhow::Result<Relay> {
        let l = &c.limits;
        let check = match &c.check {
            Some(k) => {
                let read = |p: &std::path::Path| {
                    std::fs::read_to_string(p)
                        .map(|s| s.trim().to_string())
                        .map_err(|e| anyhow::anyhow!("reading {}: {e}", p.display()))
                };
                let handles = k.handle_files.iter().map(|p| read(p)).collect::<anyhow::Result<Vec<_>>>()?;
                Some((hash(&read(&k.token_file)?), handles))
            }
            None => None,
        };
        Ok(Relay {
            db,
            deliver,
            pushes: limits::Buckets::new(l.per_handle_burst, l.per_handle_per_minute, Duration::from_secs(60)),
            registrations: limits::Buckets::new(
                l.registrations_burst,
                l.registrations_per_hour,
                Duration::from_secs(3600),
            ),
            client_address_header: c.client_address_header.clone(),
            check,
            health: std::sync::Mutex::new(health::Health::new(
                c.apps
                    .values()
                    .flat_map(|a| a.apns.as_ref().map(|_| "apns").into_iter().chain(a.fcm.as_ref().map(|_| "fcm"))),
            )),
        })
    }
}

pub async fn open_db(dir: &std::path::Path) -> anyhow::Result<SqlitePool> {
    std::fs::create_dir_all(dir)?;
    let opts = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(dir.join("push.db"))
        .create_if_missing(true)
        .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
        .busy_timeout(Duration::from_secs(5));
    let db = sqlx::sqlite::SqlitePoolOptions::new().max_connections(4).connect_with(opts).await?;
    sqlx::migrate!("./migrations").run(&db).await?;
    Ok(db)
}

pub fn router(relay: Arc<Relay>) -> Router {
    Router::new()
        .route("/healthz", axum::routing::get(healthz))
        .route("/v1/devices", post(register))
        .route("/v1/devices/{handle}", put(update).delete(unregister))
        .route("/v1/push", post(push))
        .route("/v1/badge", post(badge))
        .route("/v1/check", post(check))
        .layer(axum::extract::DefaultBodyLimit::max(16 * 1024))
        .with_state(relay)
}

/// Remove registrations nobody has pushed to for six months, once a day.
pub async fn sweep(db: SqlitePool) {
    loop {
        let cutoff = jiff::Timestamp::now().as_second() - STALE_SECS;
        if let Err(e) = sqlx::query("DELETE FROM devices WHERE used_at < ?").bind(cutoff).execute(&db).await {
            tracing::warn!("removing stale registrations: {e}");
        }
        tokio::time::sleep(Duration::from_secs(24 * 3600)).await;
    }
}

fn hash(s: &str) -> String {
    hex::encode(Sha256::digest(s.as_bytes()))
}

fn random() -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>())
}

fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

fn err(status: StatusCode, error: &str, message: impl Into<String>) -> Response {
    (status, Json(json!({"error": error, "message": message.into()}))).into_response()
}

fn too_many(wait: Duration) -> Response {
    let mut r = err(StatusCode::TOO_MANY_REQUESTS, "rate_limited", "too many requests: try again later");
    let secs = wait.as_secs().max(1).to_string();
    if let Ok(v) = HeaderValue::from_str(&secs) {
        r.headers_mut().insert(header::RETRY_AFTER, v);
    }
    r
}

fn internal(e: impl std::fmt::Display) -> Response {
    tracing::warn!("{e}");
    err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "something went wrong on the relay")
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers.get(header::AUTHORIZATION)?.to_str().ok()?.strip_prefix("Bearer ")
}

fn client(relay: &Relay, headers: &HeaderMap, peer: SocketAddr) -> String {
    if let Some(name) = &relay.client_address_header
        && let Some(first) = headers.get(name.as_str()).and_then(|v| v.to_str().ok()).and_then(|v| v.split(',').next())
        && !first.trim().is_empty()
    {
        return first.trim().to_string();
    }
    peer.ip().to_string()
}

/// A push token's shape: Apple's are hex, Google's are long URL-safe strings.
fn token_ok(platform: &str, token: &str) -> bool {
    match platform {
        "apns" | "apns-sandbox" => (32..=200).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_hexdigit()),
        "fcm" => {
            (20..=4096).contains(&token.len())
                && token.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':' | b'.'))
        }
        _ => false,
    }
}

/// 503 with the reasons when Apple or Google refuses the relay's key or account, or most of a platform's recent sends
/// failed for reasons that aren't one phone's; each platform's counts over the last hour either way.
async fn healthz(State(relay): State<Arc<Relay>>) -> Response {
    let (ok, body) = relay.health.lock().unwrap_or_else(|e| e.into_inner()).report(std::time::Instant::now());
    let status = if ok { StatusCode::OK } else { StatusCode::SERVICE_UNAVAILABLE };
    (status, Json(body)).into_response()
}

#[derive(Deserialize)]
struct Register {
    app: String,
    platform: String,
    token: String,
}

async fn register(
    State(relay): State<Arc<Relay>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(r): Json<Register>,
) -> Response {
    if let Err(wait) = relay.registrations.take(&client(&relay, &headers, peer)) {
        return too_many(wait);
    }
    let platforms = relay.deliver.platforms(&r.app);
    if platforms.is_empty() {
        return err(StatusCode::BAD_REQUEST, "unknown_app", format!("this relay doesn't push to {}", r.app));
    }
    if !platforms.contains(&r.platform.as_str()) {
        return err(
            StatusCode::BAD_REQUEST,
            "unknown_platform",
            format!("{} isn't pushed to on {}", r.app, r.platform),
        );
    }
    if !token_ok(&r.platform, &r.token) {
        return err(StatusCode::BAD_REQUEST, "bad_token", "that isn't a push token");
    }
    let (handle, key) = (format!("ph_{}", random()), random());
    let t = now();
    let res = sqlx::query("INSERT INTO devices (handle_hash, key_hash, app, platform, token, created_at, updated_at, used_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)")
        .bind(hash(&handle))
        .bind(hash(&key))
        .bind(&r.app)
        .bind(&r.platform)
        .bind(&r.token)
        .bind(t)
        .bind(t)
        .bind(t)
        .execute(&relay.db)
        .await;
    match res {
        Ok(_) => (StatusCode::CREATED, Json(json!({"handle": handle, "key": key}))).into_response(),
        Err(e) => internal(e),
    }
}

/// The registration `handle` names, when `headers` carry its key. Unknown handle and wrong key answer alike.
async fn owned(relay: &Relay, handle: &str, headers: &HeaderMap) -> Result<String, Box<Response>> {
    let not_found = || Box::new(err(StatusCode::NOT_FOUND, "not_found", "no such registration"));
    let key = bearer(headers).ok_or_else(not_found)?;
    let row: Option<(String,)> = sqlx::query_as("SELECT key_hash FROM devices WHERE handle_hash = ?")
        .bind(hash(handle))
        .fetch_optional(&relay.db)
        .await
        .map_err(|e| Box::new(internal(e)))?;
    match row {
        Some((k,)) if k == hash(key) => Ok(hash(handle)),
        _ => Err(not_found()),
    }
}

#[derive(Deserialize)]
struct Update {
    token: String,
    #[serde(default)]
    platform: Option<String>,
}

async fn update(
    State(relay): State<Arc<Relay>>,
    Path(handle): Path<String>,
    headers: HeaderMap,
    Json(u): Json<Update>,
) -> Response {
    let h = match owned(&relay, &handle, &headers).await {
        Ok(h) => h,
        Err(r) => return *r,
    };
    let row: Result<(String, String), _> =
        sqlx::query_as("SELECT app, platform FROM devices WHERE handle_hash = ?").bind(&h).fetch_one(&relay.db).await;
    let (app, old) = match row {
        Ok(r) => r,
        Err(e) => return internal(e),
    };
    let platform = u.platform.unwrap_or(old);
    if !relay.deliver.platforms(&app).contains(&platform.as_str()) || !token_ok(&platform, &u.token) {
        return err(StatusCode::BAD_REQUEST, "bad_token", "that isn't a push token for this app");
    }
    let res =
        sqlx::query("UPDATE devices SET token = ?, platform = ?, updated_at = ?, used_at = ? WHERE handle_hash = ?")
            .bind(&u.token)
            .bind(&platform)
            .bind(now())
            .bind(now())
            .bind(&h)
            .execute(&relay.db)
            .await;
    match res {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => internal(e),
    }
}

async fn unregister(State(relay): State<Arc<Relay>>, Path(handle): Path<String>, headers: HeaderMap) -> Response {
    let h = match owned(&relay, &handle, &headers).await {
        Ok(h) => h,
        Err(r) => return *r,
    };
    match sqlx::query("DELETE FROM devices WHERE handle_hash = ?").bind(&h).execute(&relay.db).await {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => internal(e),
    }
}

#[derive(Deserialize)]
// Strict on purpose: anything beside the sealed payload could carry readable text past it, so a field this relay
// doesn't know is refused (422), and adding one is a new version of push-relay (docs/compatibility.md).
#[serde(deny_unknown_fields)]
struct PushBody {
    handle: String,
    sealed: String,
    #[serde(default)]
    collapse: Option<String>,
    #[serde(default)]
    urgent: bool,
}

async fn device(relay: &Relay, handle_hash: &str) -> Result<Option<Device>, Box<Response>> {
    let row: Option<(String, String, String)> =
        sqlx::query_as("SELECT app, platform, token FROM devices WHERE handle_hash = ?")
            .bind(handle_hash)
            .fetch_optional(&relay.db)
            .await
            .map_err(|e| Box::new(internal(e)))?;
    Ok(row.map(|(app, platform, token)| Device { app, platform, token }))
}

/// Send `push` to the registration, removing it if the token is gone.
async fn send(relay: &Relay, h: &str, d: &Device, push: &Push) -> Outcome {
    let out = relay.deliver.deliver(d, push).await;
    relay.health.lock().unwrap_or_else(|e| e.into_inner()).record(&d.platform, &out, std::time::Instant::now());
    let q = match out {
        Outcome::Gone => sqlx::query("DELETE FROM devices WHERE handle_hash = ?").bind(h),
        // At most one write a day per registration, for the sweep.
        _ => sqlx::query("UPDATE devices SET used_at = ? WHERE handle_hash = ? AND used_at < ?")
            .bind(now())
            .bind(h)
            .bind(now() - 24 * 3600),
    };
    if let Err(e) = q.execute(&relay.db).await {
        tracing::warn!("recording a push's outcome: {e}");
    }
    out
}

#[derive(Deserialize)]
// As strict as a push's body, for the same reason.
#[serde(deny_unknown_fields)]
struct BadgeBody {
    handle: String,
    sealed: String,
}

/// A badge update (the app icon's number, sealed): delivered silently, for the app to open in the background.
async fn badge(State(relay): State<Arc<Relay>>, Json(b): Json<BadgeBody>) -> Response {
    if let Some(r) = bad_sealed(&b.sealed) {
        return r;
    }
    let push = Push { sealed: Some(b.sealed), collapse: Some(BADGE_COLLAPSE.into()), urgent: false, silent: true };
    deliver_to(&relay, &b.handle, push).await
}

/// Why `sealed` isn't one the relay passes on, or none when it is.
fn bad_sealed(sealed: &str) -> Option<Response> {
    if sealed.is_empty() || sealed.len() > MAX_SEALED {
        return Some(err(
            StatusCode::PAYLOAD_TOO_LARGE,
            "too_large",
            format!("sealed is at most {MAX_SEALED} characters"),
        ));
    }
    if base64::engine::general_purpose::STANDARD.decode(sealed).is_err() {
        return Some(err(StatusCode::BAD_REQUEST, "bad_sealed", "sealed is base64 (standard alphabet, padded)"));
    }
    None
}

/// Sends `push` to `handle`'s phone, within the handle's rate limit.
async fn deliver_to(relay: &Relay, handle: &str, push: Push) -> Response {
    let h = hash(handle);
    if let Err(wait) = relay.pushes.take(&h) {
        return too_many(wait);
    }
    let d = match device(relay, &h).await {
        Ok(Some(d)) => d,
        Ok(None) => return err(StatusCode::GONE, "gone", "no such handle: forget it"),
        Err(r) => return *r,
    };
    match send(relay, &h, &d, &push).await {
        Outcome::Sent => (StatusCode::ACCEPTED, Json(json!({}))).into_response(),
        Outcome::Gone => err(StatusCode::GONE, "gone", "the phone is no longer registered: forget the handle"),
        Outcome::Failed(_, m) => err(StatusCode::BAD_GATEWAY, "not_delivered", m),
    }
}

async fn push(State(relay): State<Arc<Relay>>, Json(p): Json<PushBody>) -> Response {
    if let Some(r) = bad_sealed(&p.sealed) {
        return r;
    }
    if let Some(c) = &p.collapse
        && (c.is_empty() || c.len() > MAX_COLLAPSE || !c.bytes().all(|b| b.is_ascii_graphic()))
    {
        return err(
            StatusCode::BAD_REQUEST,
            "bad_collapse",
            format!("collapse is 1 to {MAX_COLLAPSE} printable characters"),
        );
    }
    let push = Push { sealed: Some(p.sealed), collapse: p.collapse, urgent: p.urgent, silent: false };
    deliver_to(&relay, &p.handle, push).await
}

/// The uptime check: a silent push to each test phone, through Apple or Google for real.
async fn check(State(relay): State<Arc<Relay>>, headers: HeaderMap) -> Response {
    let Some((token_hash, handles)) = &relay.check else {
        return err(StatusCode::NOT_FOUND, "not_found", "no check is set up");
    };
    if bearer(&headers).map(hash).as_deref() != Some(token_hash.as_str()) {
        return err(StatusCode::UNAUTHORIZED, "unauthorized", "the check's token is wrong");
    }
    let mut results = Vec::new();
    let mut ok = true;
    for handle in handles {
        let h = hash(handle);
        let (app, out) = match device(&relay, &h).await {
            Ok(Some(d)) => (
                Value::from(d.app.clone()),
                send(&relay, &h, &d, &Push { sealed: None, collapse: None, urgent: false, silent: false }).await,
            ),
            Ok(None) => (Value::Null, Outcome::Gone),
            Err(r) => return *r,
        };
        let r = match out {
            Outcome::Sent => json!({"app": app, "ok": true}),
            Outcome::Gone => json!({"app": app, "ok": false, "error": "the test phone's handle is gone"}),
            Outcome::Failed(_, m) => json!({"app": app, "ok": false, "error": m}),
        };
        ok &= r["ok"] == true;
        results.push(r);
    }
    let status = if ok { StatusCode::OK } else { StatusCode::SERVICE_UNAVAILABLE };
    (status, Json(json!({"ok": ok, "results": results}))).into_response()
}

#[cfg(test)]
mod tests;
