//! A person renames a session's tab (sc-12754, `POST /v1/sessions/rename`). The access policy decides by the tab a
//! session has now, so a new name would bring that name's allow rules with it: renaming a session to `deploy` hands
//! it what's written for `deploy@<node>`. A rename is checked as the person's `close` on the session (a share never
//! opens it) and their `start` on the new name, under every name that has gone by it, so a deny written for any of
//! them still refuses.

use fleetlayer_protocol::ext::rename_problem;
use fleetlayer_protocol::rpc::{RpcError, code};

use crate::App;

/// Whether `caller` may rename `target` (`<session>@<node>`) to `tab`, and whether its node can: nothing is asked
/// of the node until every check passes.
pub(super) async fn check(
    app: &App,
    tenant: &str,
    caller: &str,
    target: &str,
    node: &str,
    tab: &str,
    why: Option<&str>,
) -> Result<(), RpcError> {
    if let Some(problem) = rename_problem(tab) {
        return Err(RpcError::invalid_params(problem));
    }
    // A sealed name is one the control plane mustn't read, so it can't decide on one either.
    if super::names_sealed_on(app, tenant, node).await {
        return Err(RpcError::refused(format!(
            "{node}'s session names are sealed, so the control plane can't rename its sessions: rename the tab there"
        )));
    }
    crate::shares::without(crate::authz::check_why(app, tenant, caller, "close", target, why)).await?;
    let renamed = format!("{tab}@{node}");
    let detail = format!("rename {target} to {renamed}");
    super::check_bound(app, tenant, caller, "start", &renamed, tab, &detail, why).await?;
    let sessions = crate::db::node_sessions(&app.db, tenant, node).await.map_err(|e| {
        tracing::error!("reading node {node}'s sessions before a rename: {e}");
        RpcError::refused("the control plane can't check that name now: nothing was renamed, try again")
    })?;
    let (session, _) = target.rsplit_once('@').unwrap_or((target, node));
    if let Some(taken) = taken(&sessions, session, tab) {
        let mut e = RpcError::new(code::BUSY, format!("{renamed} is taken by another running session ({taken})"));
        e.data = Some(serde_json::json!({"reason": "name_taken"}));
        return Err(e);
    }
    let contracts = app.links.contracts.lock().await;
    if !contracts
        .get(&(tenant.to_string(), node.to_string()))
        .is_some_and(|c| c.capabilities.iter().any(|c| c == "rename"))
    {
        return Err(RpcError::refused(format!("{node} runs a Fleetlayer that can't rename sessions: upgrade it")));
    }
    Ok(())
}

/// The ID of another running session among a node's `sessions` that already goes by `tab`, if one does: `session`
/// (the one renamed, by its ID or its tab) keeping its own name isn't a clash.
fn taken(sessions: &[serde_json::Value], session: &str, tab: &str) -> Option<String> {
    sessions
        .iter()
        .filter(|s| s["ended"].is_null() && s["meta"]["tab"].as_str() == Some(tab))
        .map(|s| s["sessionId"].as_str().unwrap_or_default().to_string())
        .find(|id| id != session && tab != session)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn a_name_another_running_session_has_is_taken() {
        let sessions = [
            json!({"sessionId": "s1", "meta": {"tab": "planning"}}),
            json!({"sessionId": "s2", "meta": {"tab": "deploy"}}),
            json!({"sessionId": "s3", "meta": {"tab": "old"}, "ended": "2026-12-01T00:00:00Z"}),
        ];
        assert_eq!(super::taken(&sessions, "s1", "deploy"), Some("s2".into()));
        assert_eq!(super::taken(&sessions, "planning", "deploy"), Some("s2".into()));
        // An ended session's name is free, and so is a session's own.
        assert_eq!(super::taken(&sessions, "s1", "old"), None);
        assert_eq!(super::taken(&sessions, "s1", "planning"), None);
        assert_eq!(super::taken(&sessions, "planning", "planning"), None);
        assert_eq!(super::taken(&sessions, "s1", "review"), None);
    }
}
