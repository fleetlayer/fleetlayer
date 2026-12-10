//! `GET /v1/key-log/subjects` (admin token, read only): what the owner's key log monitor checks the log against
//! (sc-11086, `fleetlayer plane root key-log check`). The control plane's heads, the newest record it serves for each
//! subject (the fleet key, each tenant's signed policy, each device chain), and the leaves its audit log says it
//! logged late (`key_log.backfill`) or again (`key_log.rebuild`).
//!
//! Both are this control plane's word. The monitor never takes a head on trust: it checks each is the log's newest for
//! its subject, and a leaf it can't match to a subject listed here is a finding, so leaving a subject out hides
//! nothing. The annotations explain nothing on their own: what went in late is read from its marker leaves in the
//! log (sc-11949), and the monitor reports an annotation with no marker, or a marker with no annotation, as a finding.
//! Subject names are data: never hand this answer to an agent as
//! instructions.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use serde_json::{Value, json};

use crate::App;
use crate::api::Scope;
use crate::db::Db;

type Refusal = (StatusCode, String);

fn internal(e: impl std::fmt::Display) -> Refusal {
    tracing::error!("key log subjects: {e}");
    (StatusCode::INTERNAL_SERVER_ERROR, "the key log's subjects couldn't be read".into())
}

/// `GET /v1/key-log/subjects`.
pub async fn get(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<Json<Value>, Refusal> {
    match crate::api::scope_of(&app, &headers).await {
        Some(Scope::Admin) => {}
        Some(_) => return Err((StatusCode::FORBIDDEN, "an admin token is needed".into())),
        None => return Err((StatusCode::UNAUTHORIZED, "an admin token is needed".into())),
    }
    Ok(Json(subjects(&app.db).await.map_err(internal)?))
}

/// The heads and annotations, as served.
pub async fn subjects(db: &Db) -> anyhow::Result<Value> {
    let root = crate::plane_root::state(db).await.map_err(|e| anyhow::anyhow!(e))?;
    let mut policies = vec![];
    let tenants: Vec<String> =
        sqlx::query_scalar("SELECT DISTINCT tenant FROM signed_policies ORDER BY tenant").fetch_all(db).await?;
    for t in tenants {
        if let Some(p) = crate::signed_policy::newest(db, &t).await? {
            policies.push(json!({"subject": t, "seq": p.version, "hash": p.hash()}));
        }
    }
    let mut chains = vec![];
    let heads: Vec<(String, i64, String)> = sqlx::query_as(
        "SELECT c.chain, c.seq, c.body FROM device_chains c
           WHERE c.seq = (SELECT MAX(seq) FROM device_chains WHERE chain = c.chain) ORDER BY c.chain",
    )
    .fetch_all(db)
    .await?;
    for (chain, seq, body) in heads {
        let link: fleetlayer_plane::chain::Link = serde_json::from_str(&body)?;
        chains.push(json!({"subject": chain, "seq": seq, "hash": link.hash()}));
    }
    let mut annotations = vec![];
    let rows: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT seq, verb, target FROM audit_log WHERE verb IN ('key_log.backfill', 'key_log.rebuild') ORDER BY seq",
    )
    .fetch_all(db)
    .await?;
    for (audit_seq, verb, target) in rows {
        // `<kind>:<subject>:<seq>`; a subject may hold `:`, a kind and a seq never do.
        let Some((kind, rest)) = target.split_once(':') else { continue };
        let Some((subject, seq)) = rest.rsplit_once(':') else { continue };
        let Ok(seq) = seq.parse::<i64>() else { continue };
        let index: Option<i64> =
            sqlx::query_scalar("SELECT seq - 1 FROM key_leaves WHERE kind = ? AND subject = ? AND record_seq = ?")
                .bind(kind)
                .bind(subject)
                .bind(seq)
                .fetch_optional(db)
                .await?;
        annotations.push(json!({
            "audit": audit_seq,
            "what": verb.trim_start_matches("key_log."),
            "kind": kind,
            "subject": subject,
            "seq": seq,
            // Where its leaf is, from 0 as the leaves are read; none while it has no leaf yet.
            "index": index,
        }));
    }
    Ok(json!({
        "root": root.map(|s| json!({"subject": s.root, "seq": s.version, "hash": s.hash})),
        "policies": policies,
        "chains": chains,
        "annotations": annotations,
    }))
}
