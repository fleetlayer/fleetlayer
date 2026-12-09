//! What nodes check the key transparency log with (sc-9497): proofs that the records they take are logged
//! (`link/key_proof`), and admins' bindings of the log's key to the plane root (`fleetlayer_plane::key_log`), so a node
//! takes the log's key from an admin's signature rather than from this plane.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use base64::Engine as _;
use fleetlayer_plane::key_log::Binding;
use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::RpcError;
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

/// Root proofs asked per minute from one address, and from all of them: the route takes no token.
const ROOT_PROOFS_PER_SOURCE: usize = 30;
const ROOT_PROOFS_PER_MINUTE: usize = 600;

type Recent = std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, Vec<i64>>>>;
/// Binding posts by time, per source address.
static POSTS: Recent = std::sync::LazyLock::new(Default::default);
/// Root proofs asked by time, per source address.
static ROOT_PROOFS: Recent = std::sync::LazyLock::new(Default::default);

/// Whether one more binding post from `source` fits the limits.
fn may_post(source: &str, now_ms: i64) -> bool {
    may(&POSTS, (POSTS_PER_SOURCE, POSTS_PER_MINUTE), source, now_ms)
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

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

fn internal(e: impl std::fmt::Display) -> Refusal {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

/// The key log's key, as nodes see it and admins sign it.
fn log_key() -> String {
    crate::key_log::log().verifier().to_string()
}

/// [`prove_on`] the control plane's key log.
pub async fn prove(db: &Db, req: l::KeyProof) -> Result<l::KeyProofReply, RpcError> {
    prove_on(crate::key_log::log(), db, req).await
}

/// `link/key_proof`: for each record, where it is in the checkpoint asked for (the latest one at least `cosigned` of
/// the log's witnesses cosigned, or the latest the log signed), with the consistency proof from `since`, the log's key
/// and its admins' bindings.
pub async fn prove_on(log: &Log, db: &Db, req: l::KeyProof) -> Result<l::KeyProofReply, RpcError> {
    if req.records.len() > l::MAX_KEY_RECORDS {
        return Err(RpcError::refused(format!("at most {} records at once", l::MAX_KEY_RECORDS)));
    }
    let failed = |e: anyhow::Error| RpcError::internal(format!("the key log: {e}"));
    let signed = log.signed_size(db).await.map_err(RpcError::internal)?.unwrap_or(0);
    let (size, checkpoint) = match req.cosigned.filter(|c| *c > 0) {
        Some(c) => match log.latest_witnessed(db, c, signed).await.map_err(failed)? {
            Some((size, note)) => (size, Some(note)),
            None => (0, None),
        },
        None if signed > 0 => (signed, log.checkpoint(db, signed).await.map_err(failed)?),
        None => (0, None),
    };
    let consistency = match req.since {
        Some(old) if old > size => {
            return Err(RpcError::refused(format!(
                "the key log's tree you asked for has {size} entries, fewer than the {old} you saw"
            )));
        }
        Some(old) if old > 0 && old < size => log.consistency_proof(db, old, size).await.map_err(failed)?,
        _ => vec![],
    };
    let mut records = Vec::with_capacity(req.records.len());
    for r in &req.records {
        let seq: Option<i64> = sqlx::query_scalar(
            "SELECT seq FROM key_log WHERE kind = ? AND subject = ? AND record_seq = ? AND hash = ?",
        )
        .bind(&r.kind)
        .bind(&r.subject)
        .bind(i64::try_from(r.seq).unwrap_or(i64::MAX))
        .bind(&r.hash)
        .fetch_optional(db)
        .await
        .map_err(RpcError::internal)?;
        let index = seq.and_then(|s| u64::try_from(s).ok()).filter(|s| *s <= size).map(|s| s - 1);
        let proof = match index {
            Some(i) => {
                log.inclusion_proof(db, i, size).await.map_err(failed)?.iter().map(|h| b64().encode(h)).collect()
            }
            None => vec![],
        };
        records.push(l::KeyInclusion { index, proof });
    }
    Ok(l::KeyProofReply {
        checkpoint,
        consistency: consistency.iter().map(|h| b64().encode(h)).collect(),
        records,
        log_key: log.verifier().to_string(),
        bindings: bindings_of(db, &log.verifier().to_string()).await.map_err(RpcError::internal)?,
    })
}

/// Every admin's binding of the key log's current key, oldest signer first.
pub async fn bindings(db: &Db) -> anyhow::Result<Vec<Value>> {
    bindings_of(db, &log_key()).await
}

async fn bindings_of(db: &Db, key: &str) -> anyhow::Result<Vec<Value>> {
    let rows: Vec<String> = sqlx::query_scalar("SELECT body FROM key_log_bindings WHERE log_key = ? ORDER BY signer")
        .bind(key)
        .fetch_all(db)
        .await?;
    rows.iter().map(|b| serde_json::from_str(b).map_err(Into::into)).collect()
}

/// Take an admin's binding of the key log's key: signed by an admin of the root now, for this plane's root and this
/// log's key, and newer than the one kept from that admin.
pub async fn accept(db: &Db, b: &Binding, now: i64) -> Result<(), Refusal> {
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
    let done = sqlx::query(
        "INSERT INTO key_log_bindings (signer, log_key, body, at) VALUES (?, ?, ?, ?)
         ON CONFLICT (signer) DO UPDATE SET log_key = excluded.log_key, body = excluded.body, at = excluded.at
         WHERE excluded.at > key_log_bindings.at",
    )
    .bind(&b.signer.kid)
    .bind(&b.key)
    .bind(serde_json::to_string(b).map_err(internal)?)
    .bind(b.at)
    .execute(db)
    .await
    .map_err(internal)?;
    if done.rows_affected() != 1 {
        return Err((StatusCode::CONFLICT, "a newer binding from that admin is kept already".into()));
    }
    Ok(())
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
    accept(&app.db, &b, jiff::Timestamp::now().as_second()).await?;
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

/// `POST /v1/key-log/root-proof`: [`prove`] for plane root heads only, for a node checking the root before its link is
/// up (the root is public, so the route takes no token; tenants' policy heads are proven over the link, which knows
/// who asks).
pub async fn root_proof(
    State(app): State<Arc<App>>,
    parts: axum::http::request::Parts,
    Json(req): Json<l::KeyProof>,
) -> Result<Json<l::KeyProofReply>, Refusal> {
    if !may(
        &ROOT_PROOFS,
        (ROOT_PROOFS_PER_SOURCE, ROOT_PROOFS_PER_MINUTE),
        &crate::node_tokens::source(&parts),
        crate::db::now_ms(),
    ) {
        return Err((StatusCode::TOO_MANY_REQUESTS, "too many key log proofs asked from here: wait a minute".into()));
    }
    let root = fleetlayer_tlog::key_leaf::Kind::Root.name();
    if req.records.iter().any(|r| r.kind != root) {
        return Err((StatusCode::BAD_REQUEST, format!("only {root} records are proven here; others over the link")));
    }
    prove(&app.db, req).await.map(Json).map_err(|e| {
        let status = if e.code == fleetlayer_protocol::rpc::code::INTERNAL_ERROR {
            StatusCode::INTERNAL_SERVER_ERROR
        } else {
            StatusCode::BAD_REQUEST
        };
        (status, e.message)
    })
}

#[cfg(test)]
#[path = "key_proof_tests.rs"]
mod tests;
