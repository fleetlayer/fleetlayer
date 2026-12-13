//! `POST /v1/sessions/rename`: a person renames a running session's tab from the phone or the dashboard (sc-12754).

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use fleetlayer_protocol::link::SessionAction;

use super::{ApiResult, Speak, acting_person_by, rpc_status};
use crate::App;

#[derive(Debug, serde::Deserialize)]
pub struct PostRename {
    /// `<tab>@<node>`.
    to: String,
    /// The new tab: up to 64 characters, no `@`, backtick or control character, not starting with `-`, not reserved.
    tab: String,
}

/// `POST /v1/sessions/rename` `{to, tab}`: a signed-in person renames a running session's tab in its session manager,
/// so it becomes `<tab>@<node>`. Messages and approvals for the old name no longer reach it. Checked as their `close`
/// on it (a session share doesn't open it) and their `start` on the new name, since the policy decides by a session's
/// name; rate-limited and audited as them; never an agent, a service or a page's chat. Answers `SessionActed` with
/// `done` `renamed` or `unchanged` and `tab`, the name it has now, and `withdrawn`: how many approval requests waiting
/// under the old name were withdrawn, when any were. 400 for a name it can't have; 409 (`data.reason`
/// `name_taken`) when another running session has it; 403 when refused, for a session whose manager can't rename it,
/// for a node too old or whose names are sealed.
pub async fn post_rename(State(app): State<Arc<App>>, headers: HeaderMap, Json(r): Json<PostRename>) -> ApiResult {
    let refused = Speak::Refused("a page's chat doesn't rename sessions");
    let (tenant, who, _) = acting_person_by(&app, &headers, "renames a session", &r.to, refused).await?;
    let node = r.to.rsplit_once('@').map(|(_, node)| node.to_string()).unwrap_or_default();
    let before = tab_now(&app, &tenant, &r.to).await;
    let action = SessionAction::Rename { tab: r.tab };
    let done = crate::route::act_as_person(&app, &tenant, &who, &r.to, action).await.map_err(rpc_status)?;
    let mut answer = serde_json::to_value(&done).unwrap_or_default();
    // Requests still waiting under the old name would grant whichever session takes it next: they're withdrawn.
    if let Some(old) = before.filter(|old| done.done == "renamed" && done.tab.as_ref() != Some(old)) {
        let withdrawn =
            crate::approvals::withdraw_renamed(&app.db, &tenant, &format!("{old}@{node}")).await.unwrap_or_else(|e| {
                tracing::error!("withdrawing {old}@{node}'s requests after a rename: {e}");
                0
            });
        if withdrawn > 0 {
            answer["withdrawn"] = withdrawn.into();
        }
    }
    Ok(Json(answer))
}

/// The tab of the running session `to` (`<session ID or tab>@<node>`) names, as its node last pushed it.
async fn tab_now(app: &App, tenant: &str, to: &str) -> Option<String> {
    let (name, node) = to.rsplit_once('@')?;
    let sessions = crate::db::node_sessions(&app.db, tenant, node).await.ok()?;
    sessions
        .iter()
        .filter(|s| s["ended"].is_null())
        .find(|s| s["sessionId"].as_str() == Some(name) || s["meta"]["tab"].as_str() == Some(name))
        .and_then(|s| s["meta"]["tab"].as_str().map(str::to_string))
}
