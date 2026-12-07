//! `POST /v1/sessions/model` and `POST /v1/sessions/command`: a person changes a running session's model, or runs
//! one of its slash commands, from the phone and the dashboard (sc-10674).

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use fleetlayer_protocol::link::SessionAction;

use super::{ApiResult, Speak, acting_person_by, rpc_status};
use crate::App;

#[derive(Debug, serde::Deserialize)]
pub struct PostModel {
    /// `<tab>@<node>`.
    to: String,
    /// One of the session's `capabilities.model.models` (`value`): `opus`.
    model: String,
}

/// `POST /v1/sessions/model` `{to, model}`: a signed-in person moves a running session to another model, for that
/// session only (the default for new sessions stays as it is). Its node opens the agent's own model menu and chooses
/// there, while the session is idle or working. Only a person: checked as their `attach` on it (a session share
/// doesn't open it), rate-limited and audited as them; never an agent, a service or a page's chat. Answers
/// `SessionActed` with `done` `model_set` or `unchanged` (it was on that model) and `model`, the one it uses now.
/// 409 (`data.reason`) while it waits on a prompt, shows a menu or has unsent text in its input line; 403 for a model
/// its harness doesn't offer, a harness whose model Fleetlayer can't change, a node too old, or when the agent asked
/// something before switching that Fleetlayer won't answer for the person (the message says what).
pub async fn post_model(State(app): State<Arc<App>>, headers: HeaderMap, Json(m): Json<PostModel>) -> ApiResult {
    let refused = Speak::Refused("a page's chat doesn't change a session's model");
    let (tenant, who, _) = acting_person_by(&app, &headers, "changes a session's model", &m.to, refused).await?;
    let action = SessionAction::SetModel { model: m.model };
    let done = crate::route::act_as_person(&app, &tenant, &who, &m.to, action).await.map_err(rpc_status)?;
    Ok(Json(serde_json::to_value(done).unwrap_or_default()))
}

#[derive(Debug, serde::Deserialize)]
pub struct PostCommand {
    /// `<tab>@<node>`.
    to: String,
    /// One of the session's `capabilities.commandList` (`command`), exactly: `/compact`.
    command: String,
}

/// `POST /v1/sessions/command` `{to, command}`: a signed-in person runs one of a session's slash commands
/// (`capabilities.commandList`: the ones its harness runs with no arguments and without opening anything in its
/// terminal), typed in as they would type it. Checked as their `attach` on it (they could type it in its terminal; a
/// session share doesn't open it), rate-limited and audited as them; an agent's or a service's command stays the
/// `command` verb (`POST /v1/sessions/act`). Answers `SessionActed` with `done` `typed`. 409 while it works, waits on
/// a prompt or has unsent text in its input line; 403 for a command that isn't in its list.
pub async fn post_command(State(app): State<Arc<App>>, headers: HeaderMap, Json(c): Json<PostCommand>) -> ApiResult {
    let refused = Speak::Refused("a page's chat doesn't type commands into a session");
    let (tenant, who, _) = acting_person_by(&app, &headers, "types a command into a session", &c.to, refused).await?;
    let action = SessionAction::Command { command: c.command };
    let done = crate::route::act_as_person(&app, &tenant, &who, &c.to, action).await.map_err(rpc_status)?;
    Ok(Json(serde_json::to_value(done).unwrap_or_default()))
}
