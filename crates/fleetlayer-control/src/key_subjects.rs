//! `GET /v1/key-log/subjects` (admin token, a `key-log` token, or a fleet key admin device's proof; read only): what the owner's key log monitor checks the log against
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
//!
//! A hosted control plane's owner never holds its admin token, so a fleet key admin's device may read this instead
//! with a [`ReadProof`] (sc-12342): one per request, bound to this route, this control plane and the root, signed in
//! the last minute, by an admin of the root now. Each is taken once ([`Seen`]); nothing else reads that kind of proof,
//! so it opens no other route and writes nothing.
//!
//! An unattended monitor reads it with a `key-log` token (sc-12369, `fleetlayer admin token add <name> --scope
//! key-log`): the one token that reads this and nothing else. It has no [`Scope`] (`scope_of` gives it none, like a
//! scope a release doesn't know), so every other route refuses it; only [`is_key_log_token`] here names it.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use axum::Json;
use axum::extract::{OriginalUri, State};
use axum::http::{HeaderMap, Method, StatusCode};
use fleetlayer_plane::key_log_read::{AHEAD_S, ReadProof, Request, SKEW_S};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::App;
use crate::api::Scope;
use crate::db::Db;

type Refusal = (StatusCode, String);

fn internal(e: impl std::fmt::Display) -> Refusal {
    tracing::error!("key log subjects: {e}");
    (StatusCode::INTERNAL_SERVER_ERROR, "the key log's subjects couldn't be read".into())
}

/// How many proofs [`SEEN`] holds at most: far more than any owner's monitor sends in a window.
const SEEN_MAX: usize = 4_096;

/// The proofs taken, by the hash of the bytes they sign, until their window ends: each is good for one request. Never
/// by their signature, which an ES256 admin's proof would let a replay re-encode (an ECDSA signature `(r, s)` also
/// verifies as `(r, n - s)`); the nonce and moment make the signed bytes unique to the proof.
pub(crate) struct Seen {
    until: HashMap<[u8; 32], i64>,
    max: usize,
}

static SEEN: LazyLock<Mutex<Seen>> = LazyLock::new(|| Mutex::new(Seen::new(SEEN_MAX)));

impl Seen {
    pub(crate) fn new(max: usize) -> Seen {
        Seen { until: HashMap::new(), max }
    }

    /// Take the proof whose signed bytes are `signed`, signed at `at`, seen at `now`: called only once it has passed
    /// every other check, so only a
    /// fleet key admin can fill this. A proof taken before is refused, and so is a new one while every slot holds one
    /// still in its window, rather than forgetting one that could then be replayed.
    pub(crate) fn take(&mut self, signed: &[u8], at: i64, now: i64) -> Result<(), Refusal> {
        self.until.retain(|_, until| *until >= now);
        let key: [u8; 32] = Sha256::digest(signed).into();
        if self.until.contains_key(&key) {
            return Err((StatusCode::CONFLICT, "that proof was used before: sign one for each request".into()));
        }
        if self.until.len() >= self.max {
            return Err((
                StatusCode::TOO_MANY_REQUESTS,
                "too many proofs in the last minute: try again shortly".into(),
            ));
        }
        self.until.insert(key, at.max(now) + SKEW_S + AHEAD_S);
        Ok(())
    }
}

/// Whether the request's bearer token is one of the default tenant's `key-log` tokens.
pub(crate) async fn is_key_log_token(db: &Db, headers: &HeaderMap) -> anyhow::Result<bool> {
    let Some(token) = crate::api::bearer(headers) else { return Ok(false) };
    Ok(crate::db::token_info(db, token)
        .await?
        .is_some_and(|(tenant, scope, _)| tenant == crate::db::DEFAULT_TENANT && scope == crate::db::KEY_LOG_SCOPE))
}

/// `GET /v1/key-log/subjects`: with the admin token, a `key-log` token, or a fleet key admin device's [`ReadProof`]
/// in the `fleetlayer-admin-proof` header.
pub async fn get(
    State(app): State<Arc<App>>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Json<Value>, Refusal> {
    let proof = headers.get(fleetlayer_plane::policy_read::HTTP_HEADER);
    let scope = crate::api::scope_of(&app, &headers).await;
    let monitor = scope.is_none() && is_key_log_token(&app.db, &headers).await.map_err(internal)?;
    match (scope, proof) {
        (Some(Scope::Admin), _) => {}
        (None, _) if monitor => {}
        (Some(_), None) => return Err((StatusCode::FORBIDDEN, "an admin or key-log token is needed".into())),
        (None, None) => {
            return Err((
                StatusCode::UNAUTHORIZED,
                "a key-log or admin token, or a fleet key admin device's proof, is needed (`fleetlayer plane root \
                 key-log check` sends one)"
                    .into(),
            ));
        }
        (_, Some(h)) => {
            let s = crate::plane_root::state(&app.db)
                .await
                .map_err(internal)?
                .ok_or((StatusCode::CONFLICT, "this control plane has no fleet key yet".to_string()))?;
            let unauthorized = |why: String| (StatusCode::UNAUTHORIZED, why);
            let p =
                ReadProof::from_header(h.to_str().map_err(|e| unauthorized(e.to_string()))?).map_err(unauthorized)?;
            let plane = crate::plane::own_id().unwrap_or_else(|| s.plane.clone());
            let req = Request { plane: &plane, method: method.as_str(), path: uri.path(), query: uri.query() };
            let now = jiff::Timestamp::now().as_second();
            p.check(&req, &s, now).map_err(|e| (StatusCode::FORBIDDEN, e))?;
            SEEN.lock().unwrap_or_else(|e| e.into_inner()).take(
                &fleetlayer_plane::key_log_read::bytes(&p),
                p.at,
                now,
            )?;
        }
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
