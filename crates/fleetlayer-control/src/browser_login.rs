//! Signing a browser in with its browser key (sc-9994, `docs/browser-keys.md`): the dashboard asks for a challenge,
//! the browser signs it with its key (which only the dashboard's origin can use), and the dashboard sends the
//! signature here. Browsers never call the control plane: the dashboard does, with its `view` token, never a token
//! that can change anything, so a browser key signs someone in only to a dashboard that can't.
//!
//! This tells an honest dashboard who is at the browser. It narrows nothing at the control plane: a view token already
//! reads as any person it names, and a compromised dashboard learns from these routes only the person behind a key ID
//! it already holds.
//!
//! A sign-in is accepted only for an active key whose person is still a member, from the origin it was enrolled for,
//! which must still be this plane's dashboard. The dashboard rechecks a signed-in browser's key at least every minute
//! (`status`), so revoking a key or removing its person ends the browser's session within a minute. Only a signature
//! counts as using the key: the dashboard asks the browser to sign again at least daily, and a key that signs nothing for
//! 90 days can't sign in and is revoked.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::App;
use crate::api::{Scope, scope_of};
use crate::browser_keys::{Refusal, dashboard_origin, internal, refuse, unb64};
use crate::db::{DEFAULT_TENANT, Db, now_ms};

pub const LOGIN_HEADER: &str = "fleetlayer browser login v1\n";
/// How long a challenge may be used for.
pub const CHALLENGE_MS: i64 = 60_000;
/// The most challenges waiting for one key: asking for another drops the oldest, so whoever knows a key's public half
/// can't stop its browser signing in by asking for challenges it never answers.
pub const MAX_WAITING: i64 = 5;
/// `last_used_at` is written at most this often per key.
const TOUCH_EVERY_MS: i64 = 3_600_000;

/// The bytes the browser signs: the plane's ID, the dashboard's origin, the key's ID and the challenge.
pub fn login_bytes(plane: &str, origin: &str, kid: &str, challenge: &str) -> Vec<u8> {
    let mut out = LOGIN_HEADER.to_string();
    for (name, value) in [("plane", plane), ("origin", origin), ("kid", kid), ("challenge", challenge)] {
        out.push_str(&format!("{name} {}:{value}\n", value.len()));
    }
    out.into_bytes()
}

/// Only a view-only dashboard calls these, with its `view` token.
async fn dashboard_only(app: &App, headers: &HeaderMap) -> Result<(), Refusal> {
    match scope_of(app, headers).await {
        Some(Scope::View) => Ok(()),
        Some(_) => Err(refuse(StatusCode::FORBIDDEN, "only a view-only dashboard's view token signs browsers in")),
        None => Err(refuse(StatusCode::UNAUTHORIZED, "a dashboard's token is needed")),
    }
}

fn hash(challenge: &str) -> String {
    crate::db::hash(challenge)
}

/// An active view key, used within 90 days, whose person is still a member, enrolled for the plane's dashboard as it
/// is now: `(person, handle,
/// origin, public key)`. Refused otherwise, with the same answer whatever the reason, so the dashboard learns only
/// that the browser is signed out.
async fn usable(db: &Db, kid: &str, dashboard: Option<&str>) -> Result<(String, String, String, Vec<u8>), Refusal> {
    let row: Option<(String, String, String, Vec<u8>)> = sqlx::query_as(
        "SELECT k.person, m.handle, k.origin, k.public_key FROM browser_keys k
         JOIN members m ON m.tenant = k.tenant AND m.person = k.person AND m.removed_at IS NULL
         WHERE k.tenant = ? AND k.kid = ? AND k.status = 'active' AND k.scope = 'view'
           AND COALESCE(k.last_used_at, k.created_at) >= ?",
    )
    .bind(DEFAULT_TENANT)
    .bind(kid)
    .bind(now_ms() - crate::browser_keys::IDLE_EXPIRY_MS)
    .fetch_optional(db)
    .await
    .map_err(|e| internal(anyhow::Error::from(e)))?;
    let signed_out = || refuse(StatusCode::FORBIDDEN, "that browser key can't sign in: pair the browser again");
    let row = row.ok_or_else(signed_out)?;
    if dashboard != Some(row.2.as_str()) {
        return Err(signed_out());
    }
    Ok(row)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChallengeRequest {
    pub kid: String,
}

/// `POST /v1/browser_keys/challenge` `{kid}` (a dashboard's token): `{challenge, plane, expiresAt}`, a single-use
/// challenge for that key, good for a minute. At most [`MAX_WAITING`] wait for one key: the oldest goes first.
pub async fn challenge(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(r): Json<ChallengeRequest>,
) -> Result<Json<Value>, Refusal> {
    dashboard_only(&app, &headers).await?;
    challenge_for(&app.db, &r.kid, here().as_deref()).await
}

/// The plane's dashboard origin, as `control.yaml` names it.
fn here() -> Option<String> {
    dashboard_origin(crate::api::dashboard())
}

/// [`challenge`], with the dashboard's origin given.
pub async fn challenge_for(pool: &Db, kid: &str, dashboard: Option<&str>) -> Result<Json<Value>, Refusal> {
    usable(pool, kid, dashboard).await?;
    let plane = plane_id(pool).await?;
    let db = |e: sqlx::Error| internal(anyhow::Error::from(e));
    let now = now_ms();
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.map_err(db)?;
    sqlx::query("DELETE FROM browser_challenges WHERE expires_at <= ?")
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    sqlx::query(
        "DELETE FROM browser_challenges WHERE kid = ? AND hash NOT IN
           (SELECT hash FROM browser_challenges WHERE kid = ? ORDER BY rowid DESC LIMIT ?)",
    )
    .bind(kid)
    .bind(kid)
    .bind(MAX_WAITING - 1)
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    let mut bytes = [0u8; 32];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut bytes)
        .map_err(|_| internal("the OS has no randomness"))?;
    let challenge = crate::browser_keys::b64(&bytes);
    let expires = now + CHALLENGE_MS;
    sqlx::query("INSERT INTO browser_challenges (hash, kid, expires_at) VALUES (?, ?, ?)")
        .bind(hash(&challenge))
        .bind(kid)
        .bind(expires)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    tx.commit().await.map_err(db)?;
    Ok(Json(json!({"challenge": challenge, "plane": plane, "expiresAt": expires})))
}

async fn plane_id(db: &Db) -> Result<String, Refusal> {
    crate::plane_root::state(db)
        .await
        .map_err(internal)?
        .map(|s| s.plane)
        .ok_or_else(|| refuse(StatusCode::CONFLICT, "this control plane has no fleet key yet"))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifyRequest {
    pub kid: String,
    pub challenge: String,
    pub origin: String,
    /// base64url of the signature as WebCrypto makes it: r‖s, 64 bytes.
    pub sig: String,
}

/// `POST /v1/browser_keys/verify` `{kid, challenge, origin, sig}` (a dashboard's token): `{person, handle}` when the
/// browser signed the challenge with that key, from the key's origin. The challenge is used up whatever the answer.
pub async fn verify(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(r): Json<VerifyRequest>,
) -> Result<Json<Value>, Refusal> {
    dashboard_only(&app, &headers).await?;
    verify_with(&app.db, &r, here().as_deref()).await
}

/// [`verify`], with the dashboard's origin given.
pub async fn verify_with(db: &Db, r: &VerifyRequest, dashboard: Option<&str>) -> Result<Json<Value>, Refusal> {
    let taken = sqlx::query("DELETE FROM browser_challenges WHERE hash = ? AND kid = ? AND expires_at > ?")
        .bind(hash(&r.challenge))
        .bind(&r.kid)
        .bind(now_ms())
        .execute(db)
        .await
        .map_err(|e| internal(anyhow::Error::from(e)))?;
    if taken.rows_affected() != 1 {
        return Err(refuse(StatusCode::FORBIDDEN, "that challenge is used, expired or for another key: ask again"));
    }
    let (person, handle, origin, public) = usable(db, &r.kid, dashboard).await?;
    if r.origin != origin {
        return Err(refuse(StatusCode::FORBIDDEN, "that browser key was paired on another origin"));
    }
    let plane = plane_id(db).await?;
    let sig = unb64(&r.sig)?;
    ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_FIXED, &public)
        .verify(&login_bytes(&plane, &origin, &r.kid, &r.challenge), &sig)
        .map_err(|_| refuse(StatusCode::FORBIDDEN, "the signature doesn't verify with that browser key"))?;
    touch(db, &r.kid).await?;
    Ok(Json(json!({"person": person, "handle": handle})))
}

/// `GET /v1/browser_keys/<kid>/status` (a dashboard's token): `{person, handle}` while the key can still sign in,
/// 403 once it can't (revoked, its person removed, unused for 90 days, or the dashboard moved). The dashboard asks at
/// least every minute. Asking isn't using the key: only [`verify`] marks it used.
pub async fn status(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path(kid): Path<String>,
) -> Result<Json<Value>, Refusal> {
    dashboard_only(&app, &headers).await?;
    status_of(&app.db, &kid, here().as_deref()).await
}

/// [`status`], with the dashboard's origin given.
pub async fn status_of(db: &Db, kid: &str, dashboard: Option<&str>) -> Result<Json<Value>, Refusal> {
    let (person, handle, _, _) = usable(db, kid, dashboard).await?;
    Ok(Json(json!({"person": person, "handle": handle})))
}

/// Mark the key used, at most once an hour.
async fn touch(db: &Db, kid: &str) -> Result<(), Refusal> {
    let now = now_ms();
    sqlx::query("UPDATE browser_keys SET last_used_at = ? WHERE kid = ? AND COALESCE(last_used_at, 0) < ?")
        .bind(now)
        .bind(kid)
        .bind(now - TOUCH_EVERY_MS)
        .execute(db)
        .await
        .map_err(|e| internal(anyhow::Error::from(e)))?;
    Ok(())
}

#[cfg(test)]
#[path = "browser_login_tests.rs"]
mod tests;
