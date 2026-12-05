//! The plane's root document (`docs/plane-root.md`, `fleetlayer_plane::root`): its admins' device keys and its
//! recovery key's hash, made and signed on a person's device. This control plane only stores the versions and serves
//! them. It takes a version only when it extends the chain it has, signed as the rules require, so it can't add an
//! admin or replace the recovery key itself; the most it can do is refuse a version or withhold the chain.
//!
//! The one thing it decides is who may make version 1, since anyone who makes it first holds the root. That takes a
//! setup code: the admin token asks for one (`POST /v1/plane/root/setup`), it lasts 30 minutes, works once, and
//! there's no code once a root exists. On a plane someone else runs for you, they hand you the code; if they used it
//! themselves first, your device's `init` fails, which is the sign something's wrong.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use fleetlayer_plane::envelope::Binding;
use fleetlayer_plane::root::{self, Version};
use serde_json::{Value, json};
use sqlx::Row;

use crate::App;
use crate::api::{Scope, scope_of};
use crate::db::{DEFAULT_TENANT, Db};

/// How long a setup code works.
pub const SETUP_SECS: i64 = 30 * 60;
/// A version's largest JSON body (16 admins with P-256 keys fit in a few kilobytes).
pub const MAX_BODY: usize = 16 * 1024;

type Refusal = (StatusCode, String);

fn internal(e: impl std::fmt::Display) -> Refusal {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

/// The time stored versions are replayed at: they were checked against the clock when they were taken, so a clock that
/// later moves back mustn't turn the stored chain into an error.
const STORED: i64 = i64::MAX / 2;

fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

/// Every stored version, in order.
pub async fn chain(db: &Db) -> Result<Vec<Version>, String> {
    let rows = sqlx::query("SELECT body FROM plane_root WHERE tenant = ? ORDER BY version")
        .bind(DEFAULT_TENANT)
        .fetch_all(db)
        .await
        .map_err(|e| e.to_string())?;
    rows.iter()
        .map(|r| serde_json::from_str(&r.get::<String, _>(0)).map_err(|e| format!("a stored root version: {e}")))
        .collect()
}

/// Where the stored chain stands, checked from version 1; none before the root is made.
pub async fn state(db: &Db) -> Result<Option<root::State>, String> {
    let versions = chain(db).await?;
    if versions.is_empty() {
        return Ok(None);
    }
    root::replay(&versions, None, STORED).map(Some)
}

/// A new setup code, replacing any earlier one. Refused once a root exists.
pub async fn new_setup_code(db: &Db, at: i64) -> Result<(String, i64), Refusal> {
    if state(db).await.map_err(internal)?.is_some() {
        return Err((
            StatusCode::CONFLICT,
            "this plane has a root already: its admins change it from their devices".into(),
        ));
    }
    let bytes: [u8; 20] = rand::random();
    let code = format!("frs_{}", fleetlayer_plane::base32(&bytes));
    let expires = at + SETUP_SECS;
    sqlx::query(
        "INSERT INTO plane_root_setup (tenant, code_hash, expires_at) VALUES (?, ?, ?)
         ON CONFLICT (tenant) DO UPDATE SET code_hash = excluded.code_hash, expires_at = excluded.expires_at",
    )
    .bind(DEFAULT_TENANT)
    .bind(crate::db::hash(&code))
    .bind(expires)
    .execute(db)
    .await
    .map_err(internal)?;
    Ok((code, expires))
}

/// Take a version: version 1 with a live setup code (used up as it's taken), any later version on its signature
/// alone. `plane` is this plane's ID; without one there's nothing for a root to name.
pub async fn accept(
    db: &Db,
    plane: Option<&str>,
    code: Option<&str>,
    v: &Version,
    at: i64,
) -> Result<root::State, Refusal> {
    let plane = plane.ok_or((
        StatusCode::CONFLICT,
        "this plane has no identity yet: set up its plane signer first (docs/plane-identity.md)".to_string(),
    ))?;
    if v.draft.plane != plane {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("that version is for plane {}, and this is {plane}", v.draft.plane),
        ));
    }
    let mut tx = db.begin().await.map_err(internal)?;
    let rows = sqlx::query("SELECT body FROM plane_root WHERE tenant = ? ORDER BY version")
        .bind(DEFAULT_TENANT)
        .fetch_all(&mut *tx)
        .await
        .map_err(internal)?;
    let versions: Vec<Version> = rows
        .iter()
        .map(|r| serde_json::from_str(&r.get::<String, _>(0)))
        .collect::<Result<_, _>>()
        .map_err(internal)?;
    let before =
        if versions.is_empty() { None } else { Some(root::replay(&versions, None, STORED).map_err(internal)?) };
    if before.is_none() {
        let code = code.ok_or((StatusCode::UNAUTHORIZED, "making a plane's root takes its setup code".to_string()))?;
        let used = sqlx::query("DELETE FROM plane_root_setup WHERE tenant = ? AND code_hash = ? AND expires_at > ?")
            .bind(DEFAULT_TENANT)
            .bind(crate::db::hash(code))
            .bind(at)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        if used.rows_affected() != 1 {
            return Err((StatusCode::FORBIDDEN, "that setup code is wrong, used or expired: ask for a new one".into()));
        }
    }
    let state = root::check(before.as_ref(), v, at).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    let body = serde_json::to_string(v).map_err(internal)?;
    let inserted = sqlx::query(
        "INSERT INTO plane_root (tenant, version, body, accepted_at) VALUES (?, ?, ?, ?) ON CONFLICT DO NOTHING",
    )
    .bind(DEFAULT_TENANT)
    .bind(v.draft.version as i64)
    .bind(body)
    .bind(at)
    .execute(&mut *tx)
    .await
    .map_err(internal)?;
    if inserted.rows_affected() != 1 {
        return Err((
            StatusCode::CONFLICT,
            format!("version {} was taken meanwhile: fetch the root again", v.draft.version),
        ));
    }
    tx.commit().await.map_err(internal)?;
    Ok(state)
}

fn summary(s: &root::State, versions: &[Version]) -> Value {
    json!({"root": s.root, "plane": s.plane, "version": s.version, "admins": s.admins, "recovered": s.recovered,
           "versions": versions})
}

/// `GET /.well-known/fleetlayer-plane-root`: every version, and where they leave the root. Public, like the card: it
/// holds public keys and hashes, no names. 404 before a root is made.
pub async fn well_known(State(app): State<Arc<App>>) -> Result<Json<Value>, Refusal> {
    let versions = chain(&app.db).await.map_err(internal)?;
    if versions.is_empty() {
        return Err((StatusCode::NOT_FOUND, "this plane has no root yet".into()));
    }
    let s = root::replay(&versions, None, STORED).map_err(internal)?;
    Ok(Json(summary(&s, &versions)))
}

/// `POST /v1/plane/root/setup` (admin token): a setup code for making the root, `{code, expiresAt}`.
pub async fn post_setup(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<Json<Value>, Refusal> {
    match scope_of(&app, &headers).await {
        Some(Scope::Admin) => {}
        Some(_) => return Err((StatusCode::FORBIDDEN, "an admin token is needed".into())),
        None => return Err((StatusCode::UNAUTHORIZED, "an admin token is needed".into())),
    }
    let (code, expires) = new_setup_code(&app.db, now()).await?;
    record(&app, "admin", "plane.root.setup", "plane-root:setup", "a setup code for the root was made".into()).await?;
    Ok(Json(json!({"code": code, "expiresAt": expires})))
}

/// `POST /v1/plane/root`: one signed version. Version 1 takes the setup code as its bearer token; later versions need
/// no token, since only their signature counts.
pub async fn post_version(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Json<Value>, Refusal> {
    if body.len() > MAX_BODY {
        return Err((StatusCode::PAYLOAD_TOO_LARGE, "a root version is a few kilobytes at most".into()));
    }
    let v: Version =
        serde_json::from_slice(&body).map_err(|e| (StatusCode::BAD_REQUEST, format!("not a root version: {e}")))?;
    let code = headers
        .get("authorization")
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .filter(|c| c.starts_with("frs_"));
    let s = accept(&app.db, crate::plane::own_id().as_deref(), code, &v, now()).await?;
    let by = match &v.draft.by {
        root::By::Admin { kid } => format!("device:{kid}"),
        root::By::Recovery { .. } => "recovery-key".to_string(),
    };
    // The version is stored now: nothing after this may answer an error, or the device would think it wasn't taken.
    let admins: Vec<&str> = s.admins.iter().map(|a| a.kid.as_str()).collect();
    let target = format!("plane-root:v{}", s.version);
    if let Err(e) = record(&app, &by, "plane.root", &target, format!("admins: {}", admins.join(", "))).await {
        tracing::warn!("plane root: version {} stored, but the audit entry wasn't written: {}", s.version, e.1);
    }
    Ok(Json(json!({"root": s.root, "plane": s.plane, "version": s.version, "admins": s.admins,
                   "recovered": s.recovered})))
}

/// The sealing keys bound to the root's current admins: only theirs, the newest each.
pub async fn seal_keys(db: &Db) -> Result<Vec<Binding>, String> {
    let Some(s) = state(db).await? else { return Ok(vec![]) };
    let rows = sqlx::query("SELECT body FROM seal_keys WHERE tenant = ? ORDER BY signer")
        .bind(DEFAULT_TENANT)
        .fetch_all(db)
        .await
        .map_err(|e| e.to_string())?;
    let mut out = vec![];
    for r in rows {
        let b: Binding = serde_json::from_str(&r.get::<String, _>(0)).map_err(|e| e.to_string())?;
        if s.admins.contains(&b.signer) && b.check(&s.root, &b.signer).is_ok() {
            out.push(b);
        }
    }
    Ok(out)
}

/// Take a sealing key's binding: signed by one of the root's current admins, and newer than the one kept for it.
pub async fn accept_seal_key(db: &Db, b: &Binding, at: i64) -> Result<(), Refusal> {
    let s =
        state(db).await.map_err(internal)?.ok_or((StatusCode::CONFLICT, "this plane has no root yet".to_string()))?;
    if !s.admins.contains(&b.signer) {
        return Err((StatusCode::FORBIDDEN, format!("{} isn't one of the root's admins", b.signer.kid)));
    }
    b.check(&s.root, &b.signer).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    if b.at > at + root::SKEW_SECS {
        return Err((StatusCode::BAD_REQUEST, "that binding is dated in the future".into()));
    }
    let taken: Option<String> =
        sqlx::query_scalar("SELECT signer FROM seal_keys WHERE tenant = ? AND recipient = ? AND signer != ?")
            .bind(DEFAULT_TENANT)
            .bind(&b.recipient)
            .bind(&b.signer.kid)
            .fetch_optional(db)
            .await
            .map_err(internal)?;
    if let Some(other) = taken {
        return Err((StatusCode::CONFLICT, format!("that sealing key is bound to another device ({other})")));
    }
    let done = sqlx::query(
        "INSERT INTO seal_keys (tenant, signer, recipient, body, at) VALUES (?, ?, ?, ?, ?)
         ON CONFLICT (tenant, signer) DO UPDATE SET recipient = excluded.recipient, body = excluded.body, at = excluded.at
         WHERE excluded.at > seal_keys.at",
    )
    .bind(DEFAULT_TENANT)
    .bind(&b.signer.kid)
    .bind(&b.recipient)
    .bind(serde_json::to_string(b).map_err(internal)?)
    .bind(b.at)
    .execute(db)
    .await
    .map_err(internal)?;
    if done.rows_affected() != 1 {
        return Err((StatusCode::CONFLICT, "a newer binding for that device is kept already".into()));
    }
    Ok(())
}

/// `GET /v1/seal-keys`: the sealing keys bound to the root's admins, `{bindings}`. Public: public keys only.
pub async fn get_seal_keys(State(app): State<Arc<App>>) -> Result<Json<Value>, Refusal> {
    Ok(Json(json!({"bindings": seal_keys(&app.db).await.map_err(internal)?})))
}

/// `POST /v1/seal-keys`: one binding. Needs no token: only an admin's signature counts.
pub async fn post_seal_key(State(app): State<Arc<App>>, body: axum::body::Bytes) -> Result<Json<Value>, Refusal> {
    if body.len() > MAX_BODY {
        return Err((StatusCode::PAYLOAD_TOO_LARGE, "a binding is a few kilobytes at most".into()));
    }
    let b: Binding = serde_json::from_slice(&body)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("not a sealing key binding: {e}")))?;
    accept_seal_key(&app.db, &b, now()).await?;
    let target = format!("seal-key:{}", b.signer.kid);
    if let Err(e) =
        record(&app, &format!("device:{}", b.signer.kid), "seal.key", &target, "a sealing key bound".into()).await
    {
        tracing::warn!("seal key: stored, but the audit entry wasn't written: {}", e.1);
    }
    Ok(Json(json!({"ok": true})))
}

async fn record(app: &App, subject: &str, verb: &str, target: &str, reason: String) -> Result<(), Refusal> {
    let entry = crate::audit::Entry {
        decision: "changed".into(),
        subject: subject.into(),
        verb: verb.into(),
        target: target.into(),
        reason,
    };
    app.audit.record(&app.db, DEFAULT_TENANT, entry).await.map_err(internal)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fleetlayer_plane::Key;
    use fleetlayer_plane::root::{Admin, Alg};

    const PLANE: &str = "fp_abcdefghijklmnopqrstuvwxyz";
    const NOW: i64 = 1_765_000_000;

    fn ed(n: u8) -> (Key, Admin) {
        let k = Key::from_seed(&[n; 32]);
        let a = Admin::new(Alg::EdDSA, &k.public()).unwrap();
        (k, a)
    }

    fn first() -> Version {
        let (k, a) = ed(1);
        root::first(PLANE, &a, &Key::from_seed(&[9; 32]).public(), NOW).sign(&k)
    }

    #[tokio::test]
    async fn version_1_takes_a_live_setup_code_once() {
        let db = crate::db::open_memory().await.unwrap();
        let v1 = first();
        assert_eq!(accept(&db, Some(PLANE), None, &v1, NOW).await.unwrap_err().0, StatusCode::UNAUTHORIZED);
        assert_eq!(accept(&db, Some(PLANE), Some("frs_nope"), &v1, NOW).await.unwrap_err().0, StatusCode::FORBIDDEN);
        let (code, expires) = new_setup_code(&db, NOW).await.unwrap();
        assert_eq!(expires, NOW + SETUP_SECS);
        // An expired code is refused.
        assert_eq!(accept(&db, Some(PLANE), Some(&code), &v1, expires).await.unwrap_err().0, StatusCode::FORBIDDEN);
        let s = accept(&db, Some(PLANE), Some(&code), &v1, NOW).await.unwrap();
        assert_eq!(s.version, 1);
        // No more codes once there's a root, and the chain is served as stored.
        assert_eq!(new_setup_code(&db, NOW).await.unwrap_err().0, StatusCode::CONFLICT);
        assert_eq!(state(&db).await.unwrap().unwrap(), s);
    }

    #[tokio::test]
    async fn a_new_code_replaces_the_old_one() {
        let db = crate::db::open_memory().await.unwrap();
        let (old, _) = new_setup_code(&db, NOW).await.unwrap();
        let (new, _) = new_setup_code(&db, NOW).await.unwrap();
        assert_eq!(accept(&db, Some(PLANE), Some(&old), &first(), NOW).await.unwrap_err().0, StatusCode::FORBIDDEN);
        accept(&db, Some(PLANE), Some(&new), &first(), NOW).await.unwrap();
    }

    #[tokio::test]
    async fn only_versions_that_extend_the_chain_are_taken() {
        let db = crate::db::open_memory().await.unwrap();
        let (code, _) = new_setup_code(&db, NOW).await.unwrap();
        let s = accept(&db, Some(PLANE), Some(&code), &first(), NOW).await.unwrap();
        // A version 1 again (someone else's root) is refused, code or not.
        let (k2, a2) = ed(2);
        let other = root::first(PLANE, &a2, &Key::from_seed(&[8; 32]).public(), NOW).sign(&k2);
        assert_eq!(accept(&db, Some(PLANE), Some(&code), &other, NOW).await.unwrap_err().0, StatusCode::BAD_REQUEST);
        // Signed by someone who isn't an admin: refused.
        let forged = root::next_by_admin(&s, &a2.kid, vec![a2.clone()], NOW).sign(&k2);
        assert_eq!(accept(&db, Some(PLANE), None, &forged, NOW).await.unwrap_err().0, StatusCode::BAD_REQUEST);
        // Signed by the admin: taken with no token.
        let (k1, a1) = ed(1);
        let v2 = root::next_by_admin(&s, &a1.kid.clone(), vec![a1, a2], NOW + 1).sign(&k1);
        assert_eq!(accept(&db, Some(PLANE), None, &v2, NOW + 1).await.unwrap().version, 2);
        // The same version again is a conflict, not a second copy.
        assert!(accept(&db, Some(PLANE), None, &v2, NOW + 1).await.is_err());
        assert_eq!(chain(&db).await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn a_root_needs_this_planes_identity() {
        let db = crate::db::open_memory().await.unwrap();
        let (code, _) = new_setup_code(&db, NOW).await.unwrap();
        assert_eq!(accept(&db, None, Some(&code), &first(), NOW).await.unwrap_err().0, StatusCode::CONFLICT);
        let other = Some("fp_bbbbbbbbbbbbbbbbbbbbbbbbbb");
        assert_eq!(accept(&db, other, Some(&code), &first(), NOW).await.unwrap_err().0, StatusCode::BAD_REQUEST);
        // The code wasn't used up by the refusals.
        accept(&db, Some(PLANE), Some(&code), &first(), NOW).await.unwrap();
    }

    #[tokio::test]
    async fn only_the_roots_admins_bind_sealing_keys() {
        use fleetlayer_plane::envelope::EdSigner;
        let db = crate::db::open_memory().await.unwrap();
        let (k1, _) = ed(1);
        let pq = age::pq::Identity::generate().to_public().to_string();
        let admin = EdSigner::new(k1);
        // No root yet.
        let early = Binding::make("fr_aaaaaaaaaaaaaaaaaaaaaaaaaa", &admin, &pq, NOW).unwrap();
        assert_eq!(accept_seal_key(&db, &early, NOW).await.unwrap_err().0, StatusCode::CONFLICT);
        let (code, _) = new_setup_code(&db, NOW).await.unwrap();
        accept(&db, Some(PLANE), Some(&code), &first(), NOW).await.unwrap();
        let root = state(&db).await.unwrap().unwrap().root;
        // Made for another root: refused.
        assert_eq!(accept_seal_key(&db, &early, NOW).await.unwrap_err().0, StatusCode::BAD_REQUEST);
        let b = Binding::make(&root, &admin, &pq, NOW).unwrap();
        accept_seal_key(&db, &b, NOW).await.unwrap();
        assert_eq!(seal_keys(&db).await.unwrap(), vec![b.clone()]);
        // Someone who isn't an admin.
        let other = EdSigner::new(Key::from_seed(&[5; 32]));
        let nb = Binding::make(&root, &other, &pq, NOW).unwrap();
        assert_eq!(accept_seal_key(&db, &nb, NOW).await.unwrap_err().0, StatusCode::FORBIDDEN);
        // An older binding doesn't replace a newer one; a newer one does.
        let old = Binding::make(&root, &admin, &pq, NOW - 10).unwrap();
        assert_eq!(accept_seal_key(&db, &old, NOW).await.unwrap_err().0, StatusCode::CONFLICT);
        let newer = Binding::make(&root, &admin, &pq, NOW + 1).unwrap();
        accept_seal_key(&db, &newer, NOW + 1).await.unwrap();
        assert_eq!(seal_keys(&db).await.unwrap(), vec![newer]);
        // Another device can't claim this device's sealing key as its own.
        let s = state(&db).await.unwrap().unwrap();
        let (k1, a1) = ed(1);
        let (_, a5) = ed(5);
        let v2 = root::next_by_admin(&s, &a1.kid.clone(), vec![a1, a5], NOW + 2).sign(&k1);
        accept(&db, Some(PLANE), None, &v2, NOW + 2).await.unwrap();
        let claimed = Binding::make(&root, &other, &pq, NOW + 2).unwrap();
        assert_eq!(accept_seal_key(&db, &claimed, NOW + 2).await.unwrap_err().0, StatusCode::CONFLICT);
    }
}
