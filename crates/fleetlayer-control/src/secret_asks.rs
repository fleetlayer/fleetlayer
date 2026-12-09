//! OpenBao's ask-each-time items (`docs/guides/openbao.md`): a node asks the person to approve reading them for one
//! run. The request is strong (Touch ID or Face ID on an approver device, or the person's passkey; never a token),
//! held once, and its detail is Fleetlayer's, built from the node's request by the same code the sign-in service uses
//! to check the approval (`fleetlayer_secrets::workload::Ask`). The control plane only files it and records the
//! person's decision: the sign-in service checks the person's own signature, or its own passkey step-up, before it
//! makes the token OpenBao needs, so the control plane's word alone opens nothing.

use fleetlayer_protocol::rpc::RpcError;
use fleetlayer_secrets::workload::Ask;
use serde_json::{Value, json};
use sqlx::Row;

use crate::App;
use crate::db::new_id;

/// At most this many of a node's asks wait at once.
const PENDING_MAX: i64 = 5;

fn internal(e: impl std::fmt::Display) -> RpcError {
    RpcError::internal(e.to_string())
}

/// `link/secret_ask`.
pub async fn file(app: &App, tenant: &str, node: &str, ask: Ask) -> Result<Value, RpcError> {
    ask.validate().map_err(RpcError::invalid_params)?;
    let who = format!("-@{node}");
    let waiting: i64 = sqlx::query(
        "SELECT COUNT(*) FROM approvals WHERE tenant = ? AND subject = ? AND status = 'pending' AND target LIKE 'secret:bao@%'",
    )
    .bind(tenant)
    .bind(&who)
    .fetch_one(&app.db)
    .await
    .map_err(internal)?
    .get(0);
    if waiting >= PENDING_MAX {
        return Err(RpcError::refused(format!(
            "{node} has {waiting} OpenBao approvals waiting already: wait for the person to answer them"
        )));
    }
    let id = format!("ap_{}", new_id());
    let target = ask.target(tenant, node);
    let detail = ask.detail(tenant, node);
    crate::approvals::file_strong(app, tenant, &id, &who, "read", &target, crate::policy::ONCE, &detail, None)
        .await
        .map_err(internal)?;
    Ok(json!({"approval": id, "target": target}))
}

/// `link/secret_ask_status`: only a node's own asks.
pub async fn status(app: &App, tenant: &str, node: &str, id: &str) -> Result<Value, RpcError> {
    let row = sqlx::query(
        "SELECT status FROM approvals WHERE tenant = ? AND id = ? AND subject = ? AND target LIKE 'secret:bao@%'",
    )
    .bind(tenant)
    .bind(id)
    .bind(format!("-@{node}"))
    .fetch_optional(&app.db)
    .await
    .map_err(internal)?;
    let Some(r) = row else { return Err(RpcError::invalid_params(format!("no OpenBao approval {id} of {node}"))) };
    Ok(json!({"approval": id, "status": r.get::<String, _>(0)}))
}
