//! A tenant's access policy, signed (sc-9495, `docs/access-control.md`, "Signed policy"): the control plane's half.
//!
//! An admin of the plane root signs each version of a tenant's policy on their device
//! (`fleetlayer plane root sign-policy`), naming the version before it by hash ([`fleetlayer_plane::policy`]). The
//! plane takes a version at `POST /v1/policy` only if it follows the newest it has, and keeps every version, so nodes
//! can catch up and check the chain themselves.
//!
//! **One way, per tenant.** Once a tenant has a signed policy, the policy in force is always its newest signed version,
//! and unsigned changes (`acl apply`, `acl unapply`, policy files) are refused for it. With `signed_policy: true` in
//! `control.yaml` (hosted cells) every tenant is so from the start: one with no signed version decides with the
//! built-in default until an admin signs version 1.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use fleetlayer_plane::policy::{Head, MAX_POLICY, SignedPolicy};
use fleetlayer_plane::policy_read::ReadProof;
use serde_json::{Value, json};

use crate::App;
use crate::db::Db;

static EVERY_TENANT: AtomicBool = AtomicBool::new(false);

/// `signed_policy` from `control.yaml`, set once at start: every tenant decides only with a signed policy.
pub fn require_everywhere(on: bool) {
    EVERY_TENANT.store(on, Ordering::Relaxed);
}

pub fn required_everywhere() -> bool {
    EVERY_TENANT.load(Ordering::Relaxed)
}

/// What an unsigned change is told.
pub fn how_to_sign(tenant: &str) -> String {
    format!(
        "tenant {tenant}'s access policy is signed, so it changes only by a new version an admin signs on an admin \
         device of the fleet key: fleetlayer plane root sign-policy --url <this control plane> --policy <the policy file>"
    )
}

/// The newest signed version of `tenant`'s policy, if it has one.
pub async fn newest(db: &Db, tenant: &str) -> anyhow::Result<Option<SignedPolicy>> {
    let body: Option<String> =
        sqlx::query_scalar("SELECT body FROM signed_policies WHERE tenant = ? ORDER BY version DESC LIMIT 1")
            .bind(tenant)
            .fetch_optional(db)
            .await?;
    Ok(match body {
        Some(b) => Some(serde_json::from_str(&b)?),
        None => None,
    })
}

/// `tenant`'s signed versions after `after` and before `before`, oldest first: the ones a node keeping version `after`
/// needs to follow on to version `before` (sc-10962). At most `limit`.
pub async fn between(
    db: &Db,
    tenant: &str,
    after: u64,
    before: u64,
    limit: usize,
) -> anyhow::Result<Vec<SignedPolicy>> {
    let bodies: Vec<String> = sqlx::query_scalar(
        "SELECT body FROM signed_policies WHERE tenant = ? AND version > ? AND version < ? ORDER BY version LIMIT ?",
    )
    .bind(tenant)
    .bind(i64::try_from(after)?)
    .bind(i64::try_from(before)?)
    .bind(i64::try_from(limit)?)
    .fetch_all(db)
    .await?;
    bodies.iter().map(|b| Ok(serde_json::from_str(b)?)).collect()
}

/// Whether `tenant`'s policy changes only by signed versions: it has one, or every tenant's does here.
pub async fn required(db: &Db, tenant: &str) -> anyhow::Result<bool> {
    // A plane whose approvals come from chains takes only signed policy: otherwise whoever runs it could drop an
    // `ask:` rule, and nothing would reach anyone's chain (sc-10981).
    if required_everywhere() || crate::chain_approvals::on(db).await? {
        return Ok(true);
    }
    let any: Option<i64> = sqlx::query_scalar("SELECT 1 FROM signed_policies WHERE tenant = ? LIMIT 1")
        .bind(tenant)
        .fetch_optional(db)
        .await?;
    Ok(any.is_some())
}

type Refusal = (StatusCode, String);

fn internal(e: impl std::fmt::Display) -> Refusal {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

/// Take a signed version of a tenant's policy: for this plane's root, signed by one of its admins now, for a tenant
/// there is, following the newest version kept, and a policy the plane can hold. It's the tenant's policy from then
/// on.
pub async fn accept(db: &Db, p: &SignedPolicy, now: i64) -> Result<(), Refusal> {
    let s = crate::plane_root::state(db)
        .await
        .map_err(internal)?
        .ok_or((StatusCode::CONFLICT, "this control plane has no fleet key yet".to_string()))?;
    if !s.admins.contains(&p.signer) {
        return Err((StatusCode::FORBIDDEN, format!("{} isn't one of the fleet key's admins", p.signer.kid)));
    }
    p.check(&p.tenant, &s, now).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    let fleet = crate::directory::Fleet::load(db).await.map_err(internal)?;
    if fleet.tenant(&p.tenant).is_none_or(|t| t.id != p.tenant) {
        return Err((StatusCode::BAD_REQUEST, format!("no tenant {:?} here (give its ID)", p.tenant)));
    }
    let head = newest(db, &p.tenant).await.map_err(internal)?.map(|n| n.head());
    follows(p, head.as_ref())?;
    crate::policy::Compiled::parse(&p.policy).map_err(|e| (StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    crate::authz::sealing_allows(db, &p.tenant, &p.policy, true)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await.map_err(internal)?;
    // Another version may have been taken since `head` was read: the primary key and the check below catch it.
    let now_newest: Option<i64> = sqlx::query_scalar("SELECT MAX(version) FROM signed_policies WHERE tenant = ?")
        .bind(&p.tenant)
        .fetch_one(&mut *tx)
        .await
        .map_err(internal)?;
    if now_newest.unwrap_or(0) != i64::try_from(p.version).unwrap_or(i64::MAX) - 1 {
        return Err((StatusCode::CONFLICT, "another version was taken meanwhile: sign again on top of it".into()));
    }
    sqlx::query("INSERT INTO signed_policies (tenant, version, hash, body, at) VALUES (?, ?, ?, ?, ?)")
        .bind(&p.tenant)
        .bind(i64::try_from(p.version).map_err(internal)?)
        .bind(p.hash())
        .bind(serde_json::to_string(p).map_err(internal)?)
        .bind(p.at)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
    crate::authz::write_policy(&mut tx, &p.tenant, &p.policy).await.map_err(internal)?;
    // In the key transparency log, with the version: a version nobody can see logged isn't taken.
    let leaf = fleetlayer_tlog::KeyLeaf {
        root: p.root.clone(),
        kind: fleetlayer_tlog::key_leaf::Kind::Policy,
        subject: p.tenant.clone(),
        seq: p.version,
        hash: p.hash(),
    };
    crate::key_log::append(&mut tx, &leaf).await.map_err(internal)?;
    tx.commit().await.map_err(internal)?;
    Ok(())
}

/// [`SignedPolicy::follows`], as the answer to a request: 409 naming the newest version for one that doesn't follow.
fn follows(p: &SignedPolicy, head: Option<&Head>) -> Result<(), Refusal> {
    p.follows(head).map_err(|e| {
        let live = head.map_or_else(
            || "this tenant has no signed policy yet: sign version 1".to_string(),
            |h| format!("the newest is version {} ({})", h.version, h.hash),
        );
        (StatusCode::CONFLICT, format!("{e}; {live}"))
    })
}

/// `POST /v1/policy`: a signed version of a tenant's policy. Needs no token: only an admin's signature counts.
pub async fn post(State(app): State<Arc<App>>, body: axum::body::Bytes) -> Result<Json<Value>, Refusal> {
    if body.len() > MAX_POLICY + 8192 {
        return Err((StatusCode::PAYLOAD_TOO_LARGE, "a signed policy is 256 KiB at most".into()));
    }
    let p: SignedPolicy =
        serde_json::from_slice(&body).map_err(|e| (StatusCode::BAD_REQUEST, format!("not a signed policy: {e}")))?;
    accept(&app.db, &p, jiff::Timestamp::now().as_second()).await?;
    let entry = crate::audit::Entry {
        decision: "changed".into(),
        subject: format!("device:{}", p.signer.kid),
        verb: "acl.policy".into(),
        target: format!("policy:{}#{}", p.version, p.hash()),
        reason: format!("access policy version {} signed", p.version),
    };
    if let Err(e) = app.audit.record(&app.db, &p.tenant, entry).await {
        tracing::warn!("signed policy: stored, but the audit entry wasn't written: {e}");
    }
    tracing::info!(tenant = %p.tenant, version = p.version, signer = %p.signer.kid, "signed access policy taken");
    Ok(Json(json!({"ok": true, "version": p.version, "hash": p.hash()})))
}

#[derive(serde::Deserialize)]
pub struct HeadQuery {
    #[serde(default = "default_tenant")]
    tenant: String,
}

fn default_tenant() -> String {
    crate::db::DEFAULT_TENANT.to_string()
}

/// `GET /v1/policy/head?tenant=<id>`: the newest signed version's number, hash and time, never the policy itself, so
/// an admin's device can sign the next version on top of a head it checks against the one it kept. Needs no token: it
/// says only how many versions there are and names the newest by hash. `{"version": 0}` for a tenant with none.
pub async fn get_head(
    State(app): State<Arc<App>>,
    axum::extract::Query(q): axum::extract::Query<HeadQuery>,
) -> Result<Json<Value>, Refusal> {
    Ok(Json(match newest(&app.db, &q.tenant).await.map_err(internal)? {
        None => json!({"tenant": q.tenant, "version": 0}),
        Some(p) => json!({"tenant": q.tenant, "version": p.version, "hash": p.hash(), "at": p.at}),
    }))
}

/// Versions served per page by `GET /v1/policy/versions`: up to 256 KiB each, so a page stays under ten megabytes.
pub const VERSIONS_PAGE: usize = 32;

#[derive(serde::Deserialize)]
pub struct VersionsQuery {
    #[serde(default = "default_tenant")]
    tenant: String,
    #[serde(default)]
    after: u64,
}

/// `GET /v1/policy/versions?tenant=<id>&after=<n>`: `tenant`'s signed versions after `after`, oldest first, at most
/// [`VERSIONS_PAGE`] (`more` when there are others after them), so an admin device can replay the history before it
/// signs on top of a version it didn't sign (`fleetlayer plane root sign-policy`).
///
/// **Admins only**, by a [`ReadProof`] from an admin device of the root now in the `fleetlayer-admin-proof` header.
/// Only admins sign, so only they need the history; it can be widened later without breaking anyone, whereas narrowing
/// it later would.
pub async fn get_versions(
    State(app): State<Arc<App>>,
    headers: axum::http::HeaderMap,
    axum::extract::Query(q): axum::extract::Query<VersionsQuery>,
) -> Result<Json<Value>, Refusal> {
    let unauthorized = |why: String| (StatusCode::UNAUTHORIZED, why);
    let header =
        headers.get(fleetlayer_plane::policy_read::HTTP_HEADER).and_then(|v| v.to_str().ok()).ok_or_else(|| {
            unauthorized("an admin device's proof is needed (fleetlayer plane root sign-policy sends one)".into())
        })?;
    let proof = ReadProof::from_header(header).map_err(unauthorized)?;
    let s = crate::plane_root::state(&app.db)
        .await
        .map_err(internal)?
        .ok_or((StatusCode::CONFLICT, "this control plane has no fleet key yet".to_string()))?;
    proof.check(&q.tenant, &s, jiff::Timestamp::now().as_second()).map_err(|e| (StatusCode::FORBIDDEN, e))?;
    let mut versions =
        between(&app.db, &q.tenant, q.after, u64::MAX >> 1, VERSIONS_PAGE + 1).await.map_err(internal)?;
    let more = versions.len() > VERSIONS_PAGE;
    versions.truncate(VERSIONS_PAGE);
    Ok(Json(json!({"tenant": q.tenant, "versions": versions, "more": more})))
}

/// Who signed `tenant`'s policy in force, for `GET /v1/policy` and the dashboard: null when it isn't signed.
pub async fn signer_of(db: &Db, tenant: &str) -> anyhow::Result<Value> {
    Ok(match newest(db, tenant).await? {
        None => Value::Null,
        Some(p) => json!({
            "version": p.version,
            "hash": p.hash(),
            "at": p.at,
            "rootVersion": p.root_version,
            "by": {"kid": p.signer.kid, "alg": p.signer.alg.name()},
        }),
    })
}

#[cfg(test)]
#[path = "signed_policy_tests.rs"]
mod tests;
