//! Browser keys (sc-9994): a browser's own key, with which a view-only dashboard signs in the person it's for when the
//! plane has no sign-in service (a hosted cell before its owner sets one up). `docs/browser-keys.md` has the formats.
//!
//! The browser makes an ECDSA P-256 key it can't export (WebCrypto, kept for the dashboard's origin) and shows it as a
//! code. The plane's owner scans it with the Fleetlayer app, checks the origin, label and fingerprint, picks who it's
//! for, and the app signs an enrol statement with its plane-root admin key ([`Enrol`]). This control plane takes the
//! statement only from an admin of the root's latest version, for this plane and root, made within five minutes: the
//! admin token can't add a key. What it doesn't cover: whoever serves the pairing page (fleetlayer-cloud, for a hosted
//! cell) is trusted to make the key in the browser and show it truly at pairing, and before the root exists, whoever
//! holds the setup code decides who its admins are.
//!
//! A key is for viewing only, and for one person, whom the plane makes on first use (a person who never signs in).
//! A key is enrolled once: a revoked one stays on record, so a statement sent again does nothing. It's revoked by the
//! admin token, the person's own device, a root admin's signed statement ([`Revoke`]), signing out everywhere, or 90
//! days unused.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use base64::Engine;
use fleetlayer_plane::root::Admin;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;

use crate::App;
use crate::api::{Scope, scope_of};
use crate::db::{DEFAULT_TENANT, Db, now_ms};

pub const ENROL_HEADER: &str = "fleetlayer browser key v1\n";
pub const REVOKE_HEADER: &str = "fleetlayer browser key revoke v1\n";
pub const LIST_HEADER: &str = "fleetlayer browser keys list v1\n";
/// The largest body these routes read: a statement is a few hundred bytes.
pub const MAX_BODY: usize = 16 * 1024;
/// The longest label, in bytes.
pub const MAX_LABEL: usize = 64;
/// The most active keys one person has.
pub const MAX_KEYS: i64 = 10;
/// How far a statement's time may be from ours, either way.
const SKEW_SECS: i64 = fleetlayer_plane::SKEW_SECS;
/// A key unused for this long is revoked, as a device is signed out.
pub const IDLE_EXPIRY_MS: i64 = crate::devices::IDLE_EXPIRY_MS;

pub(crate) type Refusal = (StatusCode, String);

fn line(out: &mut String, name: &str, value: &str) {
    out.push_str(&format!("{name} {}:{value}\n", value.len()));
}

pub(crate) fn refuse(status: StatusCode, why: impl Into<String>) -> Refusal {
    (status, why.into())
}

pub(crate) fn internal(e: impl std::fmt::Display) -> Refusal {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

/// base64url without padding.
pub(crate) fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

pub(crate) fn unb64(s: &str) -> Result<Vec<u8>, Refusal> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(s)
        .map_err(|_| refuse(StatusCode::BAD_REQUEST, "keys and signatures are base64url without padding"))
}

/// An enrol statement: a root admin adds browser key `key`, made on `origin` and calling itself `label`, for viewing
/// as the person `handle`: a new person called `name` (`person: new`, refused if the handle is taken), or one the
/// plane has (`person: existing`, refused if it hasn't; `name` empty).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Enrol {
    pub plane: String,
    pub root: String,
    /// The browser's public key: base64url of the uncompressed point (65 bytes).
    pub key: String,
    pub origin: String,
    pub label: String,
    pub handle: String,
    /// `new` or `existing`.
    pub person: String,
    pub name: String,
    pub scope: String,
    /// When it was signed, in seconds.
    pub at: i64,
    /// The signing admin's key ID.
    pub by: String,
}

impl Enrol {
    /// The bytes the admin signs.
    pub fn bytes(&self) -> Vec<u8> {
        let mut out = ENROL_HEADER.to_string();
        for (name, value) in [
            ("plane", self.plane.as_str()),
            ("root", &self.root),
            ("key", &self.key),
            ("origin", &self.origin),
            ("label", &self.label),
            ("handle", &self.handle),
            ("person", &self.person),
            ("name", &self.name),
            ("scope", &self.scope),
            ("at", &self.at.to_string()),
            ("by", &self.by),
        ] {
            line(&mut out, name, value);
        }
        out.into_bytes()
    }
}

/// A revoke statement: a root admin revokes browser key `kid`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Revoke {
    pub plane: String,
    pub root: String,
    pub kid: String,
    pub at: i64,
    pub by: String,
}

impl Revoke {
    pub fn bytes(&self) -> Vec<u8> {
        let mut out = REVOKE_HEADER.to_string();
        for (name, value) in [
            ("plane", self.plane.as_str()),
            ("root", &self.root),
            ("kid", &self.kid),
            ("at", &self.at.to_string()),
            ("by", &self.by),
        ] {
            line(&mut out, name, value);
        }
        out.into_bytes()
    }
}

/// A list statement: a root admin reads the plane's browser keys (the app's paired browsers).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListKeys {
    pub plane: String,
    pub root: String,
    pub at: i64,
    pub by: String,
}

impl ListKeys {
    pub fn bytes(&self) -> Vec<u8> {
        let mut out = LIST_HEADER.to_string();
        for (name, value) in
            [("plane", self.plane.as_str()), ("root", &self.root), ("at", &self.at.to_string()), ("by", &self.by)]
        {
            line(&mut out, name, value);
        }
        out.into_bytes()
    }
}

/// A statement with its signature (base64url: ASN.1 DER for ES256, 64 bytes for EdDSA).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Signed<T> {
    pub statement: T,
    pub sig: String,
}

/// Whether `o` is an origin a dashboard is served on: `https://host[:port]`, or `http://localhost[:port]` (or
/// 127.0.0.1) for one on the person's own machine. Lowercase, no path, query, fragment or credentials.
pub fn valid_origin(o: &str) -> bool {
    let rest = if let Some(r) = o.strip_prefix("https://") {
        r
    } else if let Some(r) = o.strip_prefix("http://") {
        let host = r.split(':').next().unwrap_or_default();
        if host != "localhost" && host != "127.0.0.1" {
            return false;
        }
        r
    } else {
        return false;
    };
    let (host, port) = rest.split_once(':').map_or((rest, None), |(h, p)| (h, Some(p)));
    !host.is_empty()
        && o.len() <= 260
        && host.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
        && !host.starts_with(['.', '-'])
        && port.is_none_or(|p| !p.is_empty() && p.len() <= 5 && p.bytes().all(|b| b.is_ascii_digit()))
}

/// The root admin `by` of this plane's root as it stands, after checking the statement is for this plane and root and
/// was made within [`SKEW_SECS`] of now.
async fn admin_of(db: &Db, plane: &str, root: &str, by: &str, at: i64) -> Result<Admin, Refusal> {
    let now = now_ms() / 1000;
    if (at - now).abs() > SKEW_SECS {
        return Err(refuse(
            StatusCode::FORBIDDEN,
            "the statement wasn't made within five minutes of now: check the clock",
        ));
    }
    let state = crate::plane_root::state(db).await.map_err(internal)?.ok_or_else(|| {
        refuse(StatusCode::CONFLICT, "this control plane has no fleet key yet: set it up from the Fleetlayer app")
    })?;
    if state.plane != plane || state.root != root {
        return Err(refuse(StatusCode::FORBIDDEN, "the statement is for another control plane or fleet key"));
    }
    state
        .admins
        .into_iter()
        .find(|a| a.kid == by)
        .ok_or_else(|| refuse(StatusCode::FORBIDDEN, format!("{by} isn't an admin of this control plane's fleet key")))
}

/// The dashboard's origin from `control.yaml`'s `dashboard` (`https://host[:port]`), which `/.well-known/fleetlayer`
/// publishes: the one origin a browser key may be enrolled for.
pub fn dashboard_origin(address: Option<&str>) -> Option<String> {
    let a = address?;
    let (scheme, rest) = a.split_once("://")?;
    let host = rest.split(['/', '?', '#']).next()?.to_ascii_lowercase();
    let scheme = scheme.to_ascii_lowercase();
    // As a browser writes its origin: no default port
    let default = if scheme == "https" { ":443" } else { ":80" };
    let host = host.strip_suffix(default).unwrap_or(&host);
    Some(format!("{scheme}://{host}")).filter(|o| valid_origin(o))
}

/// `POST /v1/browser_keys` `{statement, sig}` (no bearer token: the statement is signed): enrol a browser key.
/// `{kid, person, handle, label, fingerprint}`. A refusal is a status and a plain-text reason.
pub async fn post(State(app): State<Arc<App>>, Json(s): Json<Signed<Enrol>>) -> Result<Json<Value>, Refusal> {
    enrol(&app, &s, dashboard_origin(crate::api::dashboard()).as_deref()).await
}

/// [`post`], with the dashboard's origin given.
pub async fn enrol(app: &App, s: &Signed<Enrol>, dashboard: Option<&str>) -> Result<Json<Value>, Refusal> {
    let e = &s.statement;
    if e.scope != "view" {
        return Err(refuse(StatusCode::BAD_REQUEST, "a browser key's scope is view"));
    }
    let Some(dashboard) = dashboard else {
        return Err(refuse(StatusCode::CONFLICT, "this control plane names no dashboard (dashboard: in control.yaml)"));
    };
    if e.origin != dashboard {
        return Err(refuse(
            StatusCode::FORBIDDEN,
            format!("{:?} isn't this control plane's dashboard ({dashboard})", e.origin),
        ));
    }
    if e.label.trim().is_empty() || e.label.len() > MAX_LABEL || !shown_safely(&e.label) {
        return Err(refuse(
            StatusCode::BAD_REQUEST,
            format!("a label is 1 to {MAX_LABEL} bytes, with no control or invisible formatting characters"),
        ));
    }
    // A handle, never a person's ID (`p_…`), which would name someone removed, or make a member nobody can name
    if !crate::people::valid_slug(&e.handle) || e.handle.starts_with("p_") {
        return Err(refuse(
            StatusCode::BAD_REQUEST,
            "a handle is lowercase letters, digits, . _ and -, at most 64, not starting p_",
        ));
    }
    let name = e.name.trim();
    match e.person.as_str() {
        "new" if name.is_empty() || name.chars().count() > 100 || !shown_safely(name) => {
            return Err(refuse(StatusCode::BAD_REQUEST, "a new person's name is 1 to 100 characters"));
        }
        "existing" if !e.name.is_empty() => {
            return Err(refuse(StatusCode::BAD_REQUEST, "an existing person's statement has an empty name"));
        }
        "new" | "existing" => {}
        _ => return Err(refuse(StatusCode::BAD_REQUEST, "person is new or existing")),
    }
    let public = unb64(&e.key)?;
    if public.len() != 65 || public[0] != 4 {
        return Err(refuse(StatusCode::BAD_REQUEST, "a browser key is an uncompressed P-256 point: 65 bytes"));
    }
    let admin = admin_of(&app.db, &e.plane, &e.root, &e.by, e.at).await?;
    admin.verifies(&e.bytes(), &unb64(&s.sig)?).map_err(|why| refuse(StatusCode::FORBIDDEN, why))?;
    let kid = fleetlayer_plane::kid_of(&public);
    let by = format!("fleet key {}", admin.kid);
    let tenant = DEFAULT_TENANT;
    let seen: Option<String> = sqlx::query_scalar("SELECT status FROM browser_keys WHERE kid = ? OR public_key = ?")
        .bind(&kid)
        .bind(&public)
        .fetch_optional(&app.db)
        .await
        .map_err(|e| internal(anyhow::Error::from(e)))?;
    if let Some(status) = seen {
        return Err(refuse(
            StatusCode::CONFLICT,
            format!("browser key {kid} was enrolled before ({status}): make a new one"),
        ));
    }
    let found: Option<String> =
        sqlx::query_scalar("SELECT person FROM members WHERE tenant = ? AND handle = ? AND removed_at IS NULL")
            .bind(tenant)
            .bind(&e.handle)
            .fetch_optional(&app.db)
            .await
            .map_err(|e| internal(anyhow::Error::from(e)))?;
    let person = match (e.person.as_str(), found) {
        ("existing", Some(p)) => p,
        ("existing", None) => {
            return Err(refuse(StatusCode::NOT_FOUND, format!("this control plane has no {}", e.handle)));
        }
        (_, Some(_)) => {
            return Err(refuse(StatusCode::CONFLICT, format!("{} is taken: pick another handle", e.handle)));
        }
        (_, None) => crate::people::person_add(&app.db, tenant, &e.handle, Some(name), &by)
            .await
            .map_err(|e| refuse(StatusCode::CONFLICT, e.to_string()))?,
    };
    let reason = format!(
        "a browser on {} ({}) to view as person:{}, fingerprint {}",
        e.origin,
        e.label.trim(),
        e.handle,
        fingerprint(&public)
    );
    let db = |e: sqlx::Error| internal(anyhow::Error::from(e));
    // The count, the key and its audit entry in one write transaction, so two enrolments at once can't pass 10
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await.map_err(db)?;
    let active: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM browser_keys WHERE tenant = ? AND person = ? AND status = 'active'")
            .bind(tenant)
            .bind(&person)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
    if active >= MAX_KEYS {
        return Err(refuse(
            StatusCode::CONFLICT,
            format!("{} has {MAX_KEYS} browser keys: revoke one first", e.handle),
        ));
    }
    sqlx::query(
        "INSERT INTO browser_keys (tenant, kid, public_key, person, handle, label, origin, scope, status, enrolled_by,
         created_at) VALUES (?, ?, ?, ?, ?, ?, ?, 'view', 'active', ?, ?)",
    )
    .bind(tenant)
    .bind(&kid)
    .bind(&public)
    .bind(&person)
    .bind(&e.handle)
    .bind(e.label.trim())
    .bind(&e.origin)
    .bind(&admin.kid)
    .bind(now_ms())
    .execute(&mut *tx)
    .await
    .map_err(|e| refuse(StatusCode::CONFLICT, format!("browser key {kid} was enrolled before: {e}")))?;
    crate::people::log(&mut *tx, tenant, &by, "browser_key.add", &format!("browser-key:{kid}"), &reason)
        .await
        .map_err(internal)?;
    tx.commit().await.map_err(db)?;
    let fingerprint = fingerprint(&public);
    Ok(Json(
        json!({"kid": kid, "person": person, "handle": e.handle, "label": e.label.trim(), "fingerprint": fingerprint}),
    ))
}

/// A key's fingerprint for people to compare, as approver keys show theirs.
pub fn fingerprint(public: &[u8]) -> String {
    crate::approvers::fingerprint(public)
}

/// Who's asking about browser keys: the admin token (every key), or a person's own device (theirs).
async fn asker(app: &App, headers: &HeaderMap) -> Result<Option<String>, Refusal> {
    if scope_of(app, headers).await == Some(Scope::Admin) {
        return Ok(None);
    }
    match crate::devices::of(app, headers).await? {
        Some(d) => Ok(Some(d.person)),
        None => Err(refuse(StatusCode::UNAUTHORIZED, "the admin token or a person's own device is needed")),
    }
}

/// `GET /v1/browser_keys` (the admin token: every key; a device: its person's): `{keys: [{kid, handle, label,
/// origin, status, createdAt, lastUsedAt, fingerprint}]}`.
pub async fn list(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<Json<Value>, Refusal> {
    let person = asker(&app, &headers).await?;
    keys(&app.db, person.as_deref()).await
}

/// `POST /v1/browser_keys/list` `{statement, sig}` ([`ListKeys`], no bearer token): every key, for a root admin (the
/// app's paired browsers).
pub async fn list_signed(State(app): State<Arc<App>>, Json(s): Json<Signed<ListKeys>>) -> Result<Json<Value>, Refusal> {
    let l = &s.statement;
    let admin = admin_of(&app.db, &l.plane, &l.root, &l.by, l.at).await?;
    admin.verifies(&l.bytes(), &unb64(&s.sig)?).map_err(|why| refuse(StatusCode::FORBIDDEN, why))?;
    keys(&app.db, None).await
}

/// The keys, every one or `person`'s.
async fn keys(db: &Db, person: Option<&str>) -> Result<Json<Value>, Refusal> {
    let rows = sqlx::query(
        "SELECT kid, handle, label, origin, status, created_at, last_used_at, public_key FROM browser_keys
         WHERE tenant = ? AND (? IS NULL OR person = ?) ORDER BY created_at",
    )
    .bind(DEFAULT_TENANT)
    .bind(person)
    .bind(person)
    .fetch_all(db)
    .await
    .map_err(|e| internal(anyhow::Error::from(e)))?;
    let keys: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "kid": r.get::<String, _>(0),
                "handle": r.get::<String, _>(1),
                "label": r.get::<String, _>(2),
                "origin": r.get::<String, _>(3),
                "status": r.get::<String, _>(4),
                "createdAt": r.get::<i64, _>(5),
                "lastUsedAt": r.get::<Option<i64>, _>(6),
                "fingerprint": fingerprint(&r.get::<Vec<u8>, _>(7)),
            })
        })
        .collect();
    Ok(Json(json!({"keys": keys})))
}

/// `DELETE /v1/browser_keys/<kid>`: revoke a key, with the admin token, its person's own device, or a root admin's
/// signed statement as the body (`{statement, sig}`, [`Revoke`]). `{revoked: true}`; revoking a revoked key is no
/// change.
pub async fn delete(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path(kid): Path<String>,
    body: axum::body::Bytes,
) -> Result<Json<Value>, Refusal> {
    let key: Option<(String, String)> =
        sqlx::query_as("SELECT person, status FROM browser_keys WHERE tenant = ? AND kid = ?")
            .bind(DEFAULT_TENANT)
            .bind(&kid)
            .fetch_optional(&app.db)
            .await
            .map_err(|e| internal(anyhow::Error::from(e)))?;
    let by = if body.is_empty() {
        match asker(&app, &headers).await? {
            None => "admin token".to_string(),
            Some(p) if key.as_ref().is_some_and(|(owner, _)| *owner == p) => format!("{p} (device)"),
            Some(_) => return Err(refuse(StatusCode::NOT_FOUND, format!("no browser key {kid} of yours"))),
        }
    } else {
        let s: Signed<Revoke> =
            serde_json::from_slice(&body).map_err(|e| refuse(StatusCode::BAD_REQUEST, e.to_string()))?;
        let r = &s.statement;
        if r.kid != kid {
            return Err(refuse(StatusCode::BAD_REQUEST, "the statement revokes another key"));
        }
        let admin = admin_of(&app.db, &r.plane, &r.root, &r.by, r.at).await?;
        admin.verifies(&r.bytes(), &unb64(&s.sig)?).map_err(|why| refuse(StatusCode::FORBIDDEN, why))?;
        format!("fleet key {}", admin.kid)
    };
    let Some((_, status)) = key else { return Err(refuse(StatusCode::NOT_FOUND, format!("no browser key {kid}"))) };
    if status == "active" {
        revoke(&app.db, DEFAULT_TENANT, &kid, &by, "revoked").await.map_err(internal)?;
    }
    Ok(Json(json!({"revoked": true})))
}

/// Revoke one key, on record. Whether it was active.
async fn revoke(db: &Db, tenant: &str, kid: &str, by: &str, reason: &str) -> anyhow::Result<bool> {
    revoke_if_idle(db, tenant, kid, by, reason, None).await
}

/// [`revoke`], and with `idle_before` only while the key is still unused since then, in the same statement: a key
/// that signed a browser in after the sweep picked it stays.
async fn revoke_if_idle(
    db: &Db,
    tenant: &str,
    kid: &str,
    by: &str,
    reason: &str,
    idle_before: Option<i64>,
) -> anyhow::Result<bool> {
    let mut tx = db.begin().await?;
    let done = sqlx::query(
        "UPDATE browser_keys SET status = 'revoked', revoked_at = ?, revoked_by = ?
         WHERE tenant = ? AND kid = ? AND status = 'active'
           AND (? IS NULL OR COALESCE(last_used_at, created_at) < ?)",
    )
    .bind(now_ms())
    .bind(by)
    .bind(tenant)
    .bind(kid)
    .bind(idle_before)
    .bind(idle_before)
    .execute(&mut *tx)
    .await?;
    if done.rows_affected() == 0 {
        return Ok(false);
    }
    crate::people::log(&mut *tx, tenant, by, "browser_key.revoke", &format!("browser-key:{kid}"), reason).await?;
    tx.commit().await?;
    Ok(true)
}

/// Revoke every active key of `person` (removed from `tenant`). How many.
pub async fn revoke_person(db: &Db, tenant: &str, person: &str, by: &str, reason: &str) -> anyhow::Result<usize> {
    let kids: Vec<String> =
        sqlx::query_scalar("SELECT kid FROM browser_keys WHERE tenant = ? AND person = ? AND status = 'active'")
            .bind(tenant)
            .bind(person)
            .fetch_all(db)
            .await?;
    let mut n = 0;
    for kid in kids {
        n += usize::from(revoke(db, tenant, &kid, by, reason).await?);
    }
    Ok(n)
}

/// Whether `s` shows as what it says: no control characters, and none of the invisible ones that reorder or hide text
/// (bidirectional overrides and isolates, zero-width characters, the soft hyphen, the byte order mark).
pub fn shown_safely(s: &str) -> bool {
    !s.chars().any(|c| {
        c.is_control()
            || matches!(c, '\u{00ad}' | '\u{061c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}')
            || matches!(c, '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}')
    })
}

/// Signing `person` out everywhere at `before` (milliseconds) revokes their browser keys enrolled by then. How many.
pub async fn signed_out(db: &Db, tenant: &str, person: &str, before: i64, by: &str) -> anyhow::Result<usize> {
    let kids: Vec<String> = sqlx::query_scalar(
        "SELECT kid FROM browser_keys WHERE tenant = ? AND person = ? AND status = 'active' AND created_at <= ?",
    )
    .bind(tenant)
    .bind(person)
    .bind(before)
    .fetch_all(db)
    .await?;
    let mut n = 0;
    for kid in kids {
        n += usize::from(revoke(db, tenant, &kid, by, "signed out everywhere").await?);
    }
    Ok(n)
}

/// Revoke every key unused for [`IDLE_EXPIRY_MS`]. How many.
pub async fn expire_idle(db: &Db) -> anyhow::Result<usize> {
    expire_idle_before(db, now_ms() - IDLE_EXPIRY_MS).await
}

/// [`expire_idle`], for keys unused since `before`.
async fn expire_idle_before(db: &Db, before: i64) -> anyhow::Result<usize> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT tenant, kid FROM browser_keys WHERE status = 'active' AND COALESCE(last_used_at, created_at) < ?",
    )
    .bind(before)
    .fetch_all(db)
    .await?;
    let days = IDLE_EXPIRY_MS / (24 * 3600 * 1000);
    let mut n = 0;
    for (tenant, kid) in rows {
        let why = format!("unused for {days} days");
        n += usize::from(revoke_if_idle(db, &tenant, &kid, "the device sweep", &why, Some(before)).await?);
    }
    Ok(n)
}

#[cfg(test)]
#[path = "browser_keys_tests.rs"]
pub(crate) mod tests;
