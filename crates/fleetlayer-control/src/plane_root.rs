//! The plane's root document (`docs/plane-root.md`, `fleetlayer_plane::root`): its admins' device keys and its
//! recovery key's hash, made and signed on a person's device. This control plane only stores the versions and serves
//! them. It takes a version only when it extends the chain it has, signed as the rules require, so it can't add an
//! admin or replace the recovery key itself; the most it can do is refuse a version or withhold the chain.
//!
//! The one thing it decides is who may make version 1, since anyone who makes it first holds the root. That takes a
//! setup code: the admin token asks for one (`POST /v1/plane/root/setup`), it lasts 30 minutes, works once, and
//! there's no code once a root exists. On a plane someone else runs for you, they hand you the code; if they used it
//! themselves first, your device's `init` fails, which is the sign something's wrong. A plane made for someone else (a
//! hosted cell) can also have a standing code (`setup_code_hash_file`), which works the same way, until the root is
//! made or until the expiry written beside its hash (a hosted cell's provisioner gives each code 15 minutes).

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

/// Where the standing setup code's SHA-256 (hex) is (`setup_code_hash_file`). Read at each check, not once: whoever
/// made the plane may replace it (a hosted cell's provisioner, when its owner lost the first), and a mounted Secret
/// changes in place.
static STANDING: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();

/// Set where the standing setup code's hash is, once at start.
pub fn load_standing(file: Option<&std::path::Path>) -> anyhow::Result<()> {
    if let Some(f) = file
        && standing_hash(f).is_none()
    {
        tracing::warn!(file = %f.display(), "setup_code_hash_file: no SHA-256 there (yet), so no standing setup code");
    }
    let _ = STANDING.set(file.map(std::path::Path::to_path_buf));
    Ok(())
}

/// The standing code's hash, and when it stops working (unix seconds) if the file says: `<sha-256 hex>` or
/// `<sha-256 hex> <expires>`. A hosted cell's provisioner writes codes that last 15 minutes.
fn standing_hash(f: &std::path::Path) -> Option<(String, Option<i64>)> {
    parse_standing(&std::fs::read_to_string(f).ok()?)
}

fn parse_standing(text: &str) -> Option<(String, Option<i64>)> {
    let mut words = text.split_whitespace();
    let h = words.next()?.to_ascii_lowercase();
    if h.len() != 64 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let expires = match words.next() {
        None => None,
        // An expiry that doesn't read is no code at all, never one that lasts for ever.
        Some(w) => Some(w.parse::<i64>().ok()?),
    };
    if words.next().is_some() {
        return None;
    }
    Some((h, expires))
}

fn standing_matches(code: &str, at: i64) -> bool {
    STANDING
        .get()
        .and_then(|f| f.as_deref())
        .and_then(standing_hash)
        .is_some_and(|(h, expires)| h == crate::db::hash(code) && expires.is_none_or(|e| at < e))
}

/// Whether `code` would make the root now (before it's made: a live 30-minute code or the standing one), without
/// using it up. For the steps before the root that the same code allows (`POST /v1/plane/init`).
pub async fn setup_code_ok(db: &Db, code: &str, at: i64) -> Result<bool, Refusal> {
    if state(db).await.map_err(internal)?.is_some() {
        return Ok(false);
    }
    if standing_matches(code, at) {
        return Ok(true);
    }
    let live: Option<i64> =
        sqlx::query_scalar("SELECT 1 FROM plane_root_setup WHERE tenant = ? AND code_hash = ? AND expires_at > ?")
            .bind(DEFAULT_TENANT)
            .bind(crate::db::hash(code))
            .bind(at)
            .fetch_optional(db)
            .await
            .map_err(internal)?;
    Ok(live.is_some())
}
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
pub async fn chain<'e, E: sqlx::SqliteExecutor<'e>>(db: E) -> Result<Vec<Version>, String> {
    let rows = sqlx::query("SELECT body FROM plane_root WHERE tenant = ? ORDER BY version")
        .bind(DEFAULT_TENANT)
        .fetch_all(db)
        .await
        .map_err(|e| e.to_string())?;
    rows.iter()
        .map(|r| serde_json::from_str(&r.get::<String, _>(0)).map_err(|e| format!("a stored fleet key version: {e}")))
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
            "this control plane has a fleet key already: its admins change it from their devices".into(),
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
/// alone. `plane` is this plane's ID; without one there's nothing for a root to name. For a plane its owner's app set
/// up, version 1 also needs its kit proof: use [`accept_proved`].
#[cfg(test)]
pub async fn accept(
    db: &Db,
    plane: Option<&str>,
    code: Option<&str>,
    v: &Version,
    at: i64,
) -> Result<root::State, Refusal> {
    accept_proved(db, plane, code, None, v, at).await
}

/// The signer's recovery key's hash (raw SHA-256) from the plane's kept card, for a plane set up by init.
async fn kept_recovery_hash(tx: &mut sqlx::SqliteConnection, plane: &str) -> Result<Vec<u8>, Refusal> {
    let row: Option<(String, Option<String>)> =
        sqlx::query_as("SELECT plane_id, card FROM plane_identity WHERE tenant = ?")
            .bind(DEFAULT_TENANT)
            .fetch_optional(&mut *tx)
            .await
            .map_err(internal)?;
    let not_yet =
        || (StatusCode::CONFLICT, "this control plane's card isn't kept yet: try again in a moment".to_string());
    let (id, card) = row.ok_or_else(not_yet)?;
    let card = card.ok_or_else(not_yet)?;
    if id != plane {
        return Err((StatusCode::CONFLICT, format!("this control plane's kept card is for {id}")));
    }
    let signed: fleetlayer_plane::Signed = serde_json::from_str(&card).map_err(internal)?;
    let hash =
        signed.payload["recovery_hash"].as_str().ok_or_else(|| internal("the kept card has no recovery hash"))?;
    base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, hash).map_err(internal)
}

/// [`accept`], with the kit proof sent beside version 1 (`fleetlayer-kit-proof`, [`fleetlayer_plane::kit`]). On a
/// plane its owner's app set up (`POST /v1/plane/init`), version 1 is taken only with a proof that its recovery key and
/// the one the plane's signer was set up with come from one kit: otherwise the plane would have two recovery keys, and
/// whoever held the other could replace its keys or its admins. Elsewhere (a signer set up by hand, with its own
/// recovery file) the proof isn't needed and isn't checked.
pub async fn accept_proved(
    db: &Db,
    plane: Option<&str>,
    code: Option<&str>,
    proof: Option<&fleetlayer_plane::kit::Proof>,
    v: &Version,
    at: i64,
) -> Result<root::State, Refusal> {
    let plane = plane.ok_or((
        StatusCode::CONFLICT,
        "this control plane has no identity yet: set up its control plane signer first (docs/plane-identity.md)"
            .to_string(),
    ))?;
    if v.draft.plane != plane {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("that version is for control plane {}, and this is {plane}", v.draft.plane),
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
    // The proof checked here, kept with version 1 and served with the chain, for clients to check against the card.
    let mut checked = None;
    if before.is_none() {
        let code = code.ok_or((StatusCode::UNAUTHORIZED, "making the fleet key takes its setup code".to_string()))?;
        // A plane its owner's app initialised (`POST /v1/plane/init`): only the code that init used, and that one even
        // if it was replaced since (whoever initialised the plane holds it; a replacement made in between mustn't
        // lock its owner out).
        let bound: Option<String> = sqlx::query_scalar("SELECT code_hash FROM plane_init WHERE tenant = ?")
            .bind(DEFAULT_TENANT)
            .fetch_optional(&mut *tx)
            .await
            .map_err(internal)?;
        let bound_matches = bound.as_deref() == Some(crate::db::hash(code).as_str());
        if bound.is_some() && !bound_matches {
            return Err((
                StatusCode::FORBIDDEN,
                "this control plane was set up with another setup code: its fleet key is made with that one (if you \
                 didn't set it up, someone else did first: don't use this control plane)"
                    .into(),
            ));
        }
        let used = sqlx::query("DELETE FROM plane_root_setup WHERE tenant = ? AND code_hash = ? AND expires_at > ?")
            .bind(DEFAULT_TENANT)
            .bind(crate::db::hash(code))
            .bind(at)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        if used.rows_affected() != 1 && !standing_matches(code, at) && !bound_matches {
            return Err((StatusCode::FORBIDDEN, "that setup code is wrong, used or expired: ask for a new one".into()));
        }
        if bound.is_some() {
            let proof = proof.ok_or((
                StatusCode::FORBIDDEN,
                "this control plane was set up with a recovery kit this device doesn't hold: its fleet key can only be \
                 made from that kit (no kit proof was sent)"
                    .to_string(),
            ))?;
            let hash = kept_recovery_hash(&mut tx, plane).await?;
            fleetlayer_plane::kit::check(proof, v, &hash).map_err(|e| {
                (
                    StatusCode::FORBIDDEN,
                    format!("this control plane was set up with a recovery kit this device doesn't hold ({e})"),
                )
            })?;
            checked = Some(serde_json::to_string(proof).map_err(internal)?);
        }
    }
    let state = root::check(before.as_ref(), v, at).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    // A device-chain link an admin signed must be dated before the root's next version, or the chain stops checking
    // (docs/device-chains.md): a new version is dated after every one stored.
    let latest_admin_link: Option<i64> =
        sqlx::query_scalar("SELECT MAX(admin_at) FROM device_chains").fetch_one(&mut *tx).await.map_err(internal)?;
    if let Some(t) = latest_admin_link.filter(|t| v.draft.at <= *t) {
        return Err((
            StatusCode::CONFLICT,
            format!("a device-chain link an admin signed is dated {t}: date this version after it, and sign it again"),
        ));
    }
    let body = serde_json::to_string(v).map_err(internal)?;
    let inserted = sqlx::query(
        "INSERT INTO plane_root (tenant, version, body, accepted_at, kit_proof) VALUES (?, ?, ?, ?, ?) \
         ON CONFLICT DO NOTHING",
    )
    .bind(DEFAULT_TENANT)
    .bind(v.draft.version as i64)
    .bind(body)
    .bind(at)
    .bind(checked)
    .execute(&mut *tx)
    .await
    .map_err(internal)?;
    if inserted.rows_affected() != 1 {
        return Err((
            StatusCode::CONFLICT,
            format!("version {} was taken meanwhile: fetch the fleet key again", v.draft.version),
        ));
    }
    // In the key transparency log, with the version: a root version nobody can see logged isn't taken.
    let leaf = fleetlayer_tlog::KeyLeaf {
        root: state.root.clone(),
        kind: fleetlayer_tlog::key_leaf::Kind::Root,
        subject: state.root.clone(),
        seq: v.draft.version,
        hash: state.hash.clone(),
    };
    crate::key_log::append(&mut tx, &leaf).await.map_err(internal)?;
    tx.commit().await.map_err(internal)?;
    Ok(state)
}

fn summary(s: &root::State, versions: &[Version]) -> Value {
    json!({"root": s.root, "plane": s.plane, "version": s.version, "admins": s.admins, "recovered": s.recovered,
           "versions": versions})
}

/// `GET /.well-known/fleetlayer-plane-root`: every version, and where they leave the root, and on a plane its owner's
/// app set up the kit proof version 1 came with (`kit_proof`, which clients check against the card). Public, like the
/// card: it holds public keys and hashes, no names. 404 before a root is made.
pub async fn well_known(State(app): State<Arc<App>>) -> Result<Json<Value>, Refusal> {
    let versions = chain(&app.db).await.map_err(internal)?;
    if versions.is_empty() {
        return Err((StatusCode::NOT_FOUND, "this control plane has no fleet key yet".into()));
    }
    let s = root::replay(&versions, None, STORED).map_err(internal)?;
    let mut out = summary(&s, &versions);
    if let Some(p) = kit_proof(&app.db).await.map_err(internal)? {
        out["kit_proof"] = p;
    }
    Ok(Json(out))
}

/// The kit proof version 1 came with, if this plane needed one (`accept_proved`).
async fn kit_proof(db: &Db) -> Result<Option<Value>, String> {
    let p: Option<Option<String>> =
        sqlx::query_scalar("SELECT kit_proof FROM plane_root WHERE tenant = ? AND version = 1")
            .bind(DEFAULT_TENANT)
            .fetch_optional(db)
            .await
            .map_err(|e| e.to_string())?;
    p.flatten().map(|p| serde_json::from_str(&p).map_err(|e| format!("a stored kit proof: {e}"))).transpose()
}

/// `POST /v1/plane/root/setup` (admin token): a setup code for making the root, `{code, expiresAt}`.
pub async fn post_setup(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<Json<Value>, Refusal> {
    match scope_of(&app, &headers).await {
        Some(Scope::Admin) => {}
        Some(_) => return Err((StatusCode::FORBIDDEN, "an admin token is needed".into())),
        None => return Err((StatusCode::UNAUTHORIZED, "an admin token is needed".into())),
    }
    let (code, expires) = new_setup_code(&app.db, now()).await?;
    record(&app, "admin", "plane.root.setup", "plane-root:setup", "a setup code for the fleet key was made".into())
        .await?;
    Ok(Json(json!({"code": code, "expiresAt": expires})))
}

/// `POST /v1/plane/root`: one signed version. Version 1 takes the setup code as its bearer token, and on a plane set up
/// by its owner's app the kit proof in `fleetlayer-kit-proof`; later versions need no token, since only their signature
/// counts.
pub async fn post_version(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Json<Value>, Refusal> {
    if body.len() > MAX_BODY {
        return Err((StatusCode::PAYLOAD_TOO_LARGE, "a fleet key version is a few kilobytes at most".into()));
    }
    let v: Version = serde_json::from_slice(&body)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("not a fleet key version: {e}")))?;
    let code = headers
        .get("authorization")
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .filter(|c| c.starts_with("frs_"));
    let proof = match headers.get(fleetlayer_plane::kit::HTTP_HEADER).map(|h| h.to_str()) {
        None => None,
        Some(Ok(h)) => Some(fleetlayer_plane::kit::from_header(h).map_err(|e| (StatusCode::BAD_REQUEST, e))?),
        Some(Err(_)) => return Err((StatusCode::BAD_REQUEST, "the kit proof isn't base64url".into())),
    };
    let s = accept_proved(&app.db, crate::plane::own_id().as_deref(), code, proof.as_ref(), &v, now()).await?;
    let by = match &v.draft.by {
        root::By::Admin { kid } => format!("device:{kid}"),
        root::By::Recovery { .. } => "recovery-key".to_string(),
    };
    // The version is stored now: nothing after this may answer an error, or the device would think it wasn't taken.
    let admins: Vec<&str> = s.admins.iter().map(|a| a.kid.as_str()).collect();
    let target = format!("plane-root:v{}", s.version);
    if let Err(e) = record(&app, &by, "plane.root", &target, format!("admins: {}", admins.join(", "))).await {
        tracing::warn!("fleet key: version {} stored, but the audit entry wasn't written: {}", s.version, e.1);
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

/// Take a sealing key's binding: signed by one of the root's current admins, and newer than the one kept for it. True
/// when it was stored; false when it's byte for byte the one kept already (sent again within a second), which changes
/// nothing and so is no change to audit: anyone can replay a public binding.
pub async fn accept_seal_key(db: &Db, b: &Binding, at: i64) -> Result<bool, Refusal> {
    let s = state(db)
        .await
        .map_err(internal)?
        .ok_or((StatusCode::CONFLICT, "this control plane has no fleet key yet".to_string()))?;
    if !s.admins.contains(&b.signer) {
        return Err((StatusCode::FORBIDDEN, format!("{} isn't one of the fleet key's admins", b.signer.kid)));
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
    let body = serde_json::to_string(b).map_err(internal)?;
    let done = sqlx::query(
        "INSERT INTO seal_keys (tenant, signer, recipient, body, at) VALUES (?, ?, ?, ?, ?)
         ON CONFLICT (tenant, signer) DO UPDATE SET recipient = excluded.recipient, body = excluded.body, at = excluded.at
         WHERE excluded.at > seal_keys.at",
    )
    .bind(DEFAULT_TENANT)
    .bind(&b.signer.kid)
    .bind(&b.recipient)
    .bind(&body)
    .bind(b.at)
    .execute(db)
    .await
    .map_err(internal)?;
    if done.rows_affected() == 1 {
        return Ok(true);
    }
    let kept: Option<String> = sqlx::query_scalar("SELECT body FROM seal_keys WHERE tenant = ? AND signer = ?")
        .bind(DEFAULT_TENANT)
        .bind(&b.signer.kid)
        .fetch_optional(db)
        .await
        .map_err(internal)?;
    if kept.as_deref() == Some(body.as_str()) {
        return Ok(false);
    }
    Err((StatusCode::CONFLICT, "a newer binding for that device is kept already".into()))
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
    if !accept_seal_key(&app.db, &b, now()).await? {
        return Ok(Json(json!({"ok": true})));
    }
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

    /// The standing code (a hosted cell's, from its provisioner): no expiry unless the file gives one, checked without
    /// being used up, and done once the root is made. The only test that sets it (it's read once per process).
    #[tokio::test]
    async fn a_standing_setup_code_works_until_the_root_is_made() {
        let db = crate::db::open_memory().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("setup-code-hash");
        let code = "frs_standingcodeforthetest";
        std::fs::write(&file, format!("{}\n", crate::db::hash(code))).unwrap();
        load_standing(Some(&file)).unwrap();
        let late = NOW + 365 * 24 * 3600;
        assert!(setup_code_ok(&db, code, late).await.unwrap(), "no expiry");
        // Replaced (a new code for an owner who lost the first): the new one works, the old one doesn't.
        let replaced = "frs_replacementcodeforthetest";
        std::fs::write(&file, crate::db::hash(replaced)).unwrap();
        assert!(!setup_code_ok(&db, code, NOW).await.unwrap());
        assert!(setup_code_ok(&db, replaced, NOW).await.unwrap());
        std::fs::write(&file, crate::db::hash(code)).unwrap();
        assert!(setup_code_ok(&db, code, late).await.unwrap(), "checking doesn't use it up");
        assert!(!setup_code_ok(&db, "frs_other", NOW).await.unwrap());
        // With an expiry beside the hash (a hosted cell's provisioner gives 15 minutes): it works until then.
        std::fs::write(&file, format!("{} {}\n", crate::db::hash(code), NOW + 900)).unwrap();
        assert!(setup_code_ok(&db, code, NOW + 899).await.unwrap());
        assert!(!setup_code_ok(&db, code, NOW + 900).await.unwrap(), "expired");
        let late = accept(&db, Some(PLANE), Some(code), &first(), NOW + 900).await;
        assert!(matches!(late, Err((StatusCode::FORBIDDEN, _))), "an expired code makes no fleet key");
        std::fs::write(&file, crate::db::hash(code)).unwrap();
        accept(&db, Some(PLANE), Some(code), &first(), NOW).await.unwrap();
        assert!(!setup_code_ok(&db, code, NOW).await.unwrap(), "done once the fleet key exists");
    }

    #[test]
    fn a_standing_code_reads_with_or_without_its_expiry() {
        let h = "a".repeat(64);
        assert_eq!(parse_standing(&format!("{h}\n")), Some((h.clone(), None)));
        assert_eq!(parse_standing(&format!("{h} 1800000900\n")), Some((h.clone(), Some(1_800_000_900))));
        assert_eq!(parse_standing(&format!("{h} soon")), None, "an unreadable expiry is no code, never a lasting one");
        assert_eq!(parse_standing(&format!("{h} 1 2")), None);
        assert_eq!(parse_standing("abc"), None);
        assert_eq!(parse_standing(""), None);
    }

    /// A plane its owner's app initialised takes its root only with the code that init used: another live code (a
    /// replaced one, in someone else's hands) is refused.
    #[tokio::test]
    async fn an_initialised_plane_takes_its_root_only_with_the_init_code() {
        let db = crate::db::open_memory().await.unwrap();
        let (code, _) = new_setup_code(&db, NOW).await.unwrap();
        let bind = async |code: &str| {
            sqlx::query("INSERT OR REPLACE INTO plane_init (tenant, code_hash, updated_at) VALUES (?, ?, 0)")
                .bind(DEFAULT_TENANT)
                .bind(crate::db::hash(code))
                .execute(&db)
                .await
                .unwrap();
        };
        keep_card(&db, &kit()).await;
        let proof = fleetlayer_plane::kit::prove(&first(), &kit());
        let take = async |code: &str| accept_proved(&db, Some(PLANE), Some(code), Some(&proof), &first(), NOW).await;
        bind("frs_theotherone").await;
        assert_eq!(take(&code).await.unwrap_err().0, StatusCode::FORBIDDEN);
        // The init's code works even once it's no longer a live code (a replacement was made after the init).
        bind("frs_usedbytheinit").await;
        assert_eq!(take("frs_usedbytheinit").await.unwrap().version, 1);
        assert!(setup_code_ok(&db, &code, NOW).await.is_ok_and(|ok| !ok), "the other code is done too");
    }

    /// The recovery kit [`first`] names: its seed is the root's recovery key's.
    fn kit() -> Key {
        Key::from_seed(&[9; 32])
    }

    /// Keep a card for [`PLANE`] whose recovery key is the signer's from `kit`, as init leaves it.
    async fn keep_card(db: &Db, kit: &Key) {
        use sha2::Digest;
        let signer = root::signer_recovery_key(&kit.seed());
        let hash = base64::Engine::encode(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD,
            sha2::Sha256::digest(signer.public()),
        );
        let card = Key::from_seed(&[3; 32]).sign(fleetlayer_plane::DOMAIN_CARD, &json!({"recovery_hash": hash}));
        sqlx::query(
            "INSERT INTO plane_identity (tenant, plane_id, history, updated_at, card) VALUES (?, ?, '[]', 0, ?)",
        )
        .bind(DEFAULT_TENANT)
        .bind(PLANE)
        .bind(serde_json::to_string(&card).unwrap())
        .execute(db)
        .await
        .unwrap();
    }

    /// sc-10765: on a plane its owner's app set up, version 1 needs a kit proof tying its recovery key to the one the
    /// signer was set up with. Without one, or with a recovery key from another kit (the CLI's old fresh key), the
    /// root isn't made and the code isn't used up; elsewhere no proof is needed.
    #[tokio::test]
    async fn an_initialised_plane_takes_only_a_root_from_the_same_kit() {
        let db = crate::db::open_memory().await.unwrap();
        sqlx::query("INSERT INTO plane_init (tenant, code_hash, updated_at) VALUES (?, ?, 0)")
            .bind(DEFAULT_TENANT)
            .bind(crate::db::hash("frs_init"))
            .execute(&db)
            .await
            .unwrap();
        let try_with = async |proof: Option<&fleetlayer_plane::kit::Proof>, v: &Version| {
            accept_proved(&db, Some(PLANE), Some("frs_init"), proof, v, NOW).await
        };
        // The card isn't kept yet: try again later.
        let good = fleetlayer_plane::kit::prove(&first(), &kit());
        assert_eq!(try_with(Some(&good), &first()).await.unwrap_err().0, StatusCode::CONFLICT);
        keep_card(&db, &kit()).await;
        let no_proof = try_with(None, &first()).await.unwrap_err();
        assert_eq!(no_proof.0, StatusCode::FORBIDDEN);
        assert!(no_proof.1.contains("kit proof"), "{}", no_proof.1);
        // A fresh recovery key, proved with its own kit: not the one the signer was set up with.
        let other = Key::from_seed(&[8; 32]);
        let (k1, a1) = ed(1);
        let theirs = root::first(PLANE, &a1, &other.public(), NOW).sign(&k1);
        let refused = try_with(Some(&fleetlayer_plane::kit::prove(&theirs, &other)), &theirs).await.unwrap_err();
        assert_eq!(refused.0, StatusCode::FORBIDDEN);
        assert!(refused.1.contains("signer was set up with"), "{}", refused.1);
        // Our kit's proof, for a version naming the other key.
        assert_eq!(try_with(Some(&good), &theirs).await.unwrap_err().0, StatusCode::FORBIDDEN);
        assert!(chain(&db).await.unwrap().is_empty());
        assert_eq!(try_with(Some(&good), &first()).await.unwrap().version, 1);
        // Kept with version 1 and served with the chain, for clients to check against the card (sc-10810).
        assert_eq!(kit_proof(&db).await.unwrap(), Some(serde_json::to_value(&good).unwrap()));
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
        assert_eq!(kit_proof(&db).await.unwrap(), None, "a plane set up by hand keeps no kit proof");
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
