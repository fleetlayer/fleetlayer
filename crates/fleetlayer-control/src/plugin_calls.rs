//! A signed-in person's call to a plugin on a node (`POST /v1/plugins/call`), such as releasing a lease from the
//! dashboard's Leases page (sc-10266). The control plane names the person from the connection (their device, or the
//! dashboard's delegate token naming them), rate-limits and audits the call, and passes it to the plugin's node
//! (`link/plugin_call_serve`). The plugin decides what that person may do, asking the access policy (the leases plugin:
//! whether they may close the lease holder's session), and the node passes on only the methods the plugin lists for
//! people.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::RpcError;
use serde::Deserialize;
use serde_json::Value;

use crate::App;
use crate::api::{ApiResult, Speak};

/// What a person asks for.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PluginCall {
    /// The node the plugin runs on.
    pub node: String,
    /// The plugin's name there.
    pub plugin: String,
    pub method: String,
    #[serde(default)]
    pub args: Value,
}

/// The longest arguments a call may carry.
const ARGS_MAX: usize = 16 * 1024;

/// `POST /v1/plugins/call` `{node, plugin, method, args?}`: the plugin's answer.
pub async fn post(State(app): State<Arc<App>>, headers: HeaderMap, Json(c): Json<PluginCall>) -> ApiResult {
    let to = format!("plugin:{}@{}", c.plugin, c.node);
    let refused = Speak::Refused("a page's chat doesn't call plugins");
    let (tenant, who, _) = crate::api::acting_person_by(&app, &headers, "calls a plugin", &to, refused).await?;
    Ok(Json(call_as_person(&app, &tenant, &who, &c).await.map_err(crate::api::rpc_status)?))
}

fn plain(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// [`post`], once the person is known (`person:<handle>`).
pub async fn call_as_person(app: &App, tenant: &str, person: &str, c: &PluginCall) -> Result<Value, RpcError> {
    if !person.starts_with("person:") {
        return Err(RpcError::refused("only a person calls a plugin this way"));
    }
    if !plain(&c.node) || !plain(&c.plugin) || !plain(&c.method) {
        return Err(RpcError::invalid_params("a node, plugin and method are plain names (letters, digits, - _ .)"));
    }
    let args = c.args.to_string();
    if args.len() > ARGS_MAX {
        return Err(RpcError::invalid_params("a plugin call's arguments are at most 16 KiB"));
    }
    let target = format!("plugin:{}@{}", c.plugin, c.node);
    crate::authz::act_rate(app, person, &target)?;
    // Only on a node the person may see in their fleet: someone else's machine says nothing about its plugins, in the
    // same words whether it has them or is there at all.
    if !crate::authz::may_read(app, tenant, person, &format!("-@{}", c.node)).await {
        return Err(RpcError::refused(format!("you can't call plugins on {}", c.node)));
    }
    let agreed = app
        .links
        .contracts
        .lock()
        .await
        .get(&(tenant.to_string(), c.node.clone()))
        .is_some_and(|k| k.capabilities.iter().any(|k| k == "plugin-call"));
    let peer = app.links.peer(tenant, &c.node).await;
    let Some(peer) = peer else {
        return Err(RpcError::not_here(format!("node {} is offline", c.node)));
    };
    if !agreed {
        return Err(RpcError::refused(format!(
            "{} runs a Fleetlayer that can't take people's calls to its plugins: upgrade it",
            c.node
        )));
    }
    // Written before the call goes out: nothing is done for a person that the log doesn't show.
    let shown: String = args.chars().take(300).collect();
    let entry = |decision: &str, reason: String| crate::audit::Entry {
        decision: decision.into(),
        subject: person.into(),
        verb: "call".into(),
        target: target.clone(),
        reason,
    };
    app.audit.record(&app.db, tenant, entry("allowed", format!("{} {shown}", c.method))).await.map_err(|e| {
        tracing::error!("the audit log can't be written, so a person's plugin call isn't passed on: {e}");
        RpcError::refused("the control plane's audit log can't be written now, so nothing is done")
    })?;
    let req = l::PluginCallServe {
        plugin: c.plugin.clone(),
        method: c.method.clone(),
        args: c.args.clone(),
        person: person.into(),
    };
    let answer =
        peer.request_within::<_, Value>(l::method::PLUGIN_CALL_SERVE, &req, std::time::Duration::from_secs(30)).await;
    if let Err(e) = &answer {
        let _ = app.audit.record(&app.db, tenant, entry("denied", format!("{}: {}", c.method, e.message))).await;
    }
    answer
}

#[cfg(test)]
#[path = "plugin_calls_tests.rs"]
mod tests;
