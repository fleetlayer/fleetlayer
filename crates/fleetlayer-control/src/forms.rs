//! `POST /v1/sessions/form-answer`: a person answers a form a plugin put on a session (`meta.forms`: a question its
//! agent asked with `fleetlayer ask`; `fleetlayer_protocol::forms`, sc-10149).
//!
//! Only a person answers, from their own device or the dashboard on their behalf: a node's token never reaches this
//! route, so no agent answers a question meant for a person. The answer is checked as their `answer` on the session (as
//! a prompt's is, shares included); then it goes to the session's node, which refuses it when the form names someone
//! else and otherwise asks the form's plugin. The first answer to the form's current version is taken; every
//! other device is told who answered.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use fleetlayer_protocol::forms::{AnsweredBy, QuestionAnswer};
use fleetlayer_protocol::link as l;

use crate::App;
use crate::api::ApiResult;

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostFormAnswer {
    /// The session: `<tab or session ID>@<node>`.
    to: String,
    form_id: String,
    /// The version of the form the person answered (the `version` they were shown).
    version: u32,
    answers: Vec<QuestionAnswer>,
}

pub async fn post_form_answer(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(a): Json<PostFormAnswer>,
) -> ApiResult {
    let page =
        crate::api::Speak::Refused("a page's chat doesn't answer questions: answer it in the app or the dashboard");
    let (tenant, who, _) = crate::api::acting_person_by(&app, &headers, "answers a question", &a.to, page).await?;
    let person = who.strip_prefix("person:").unwrap_or(&who).to_string();
    // Bounded before anything is recorded; the node checks the answer against its form, and who it's for.
    if let Some(problem) = fleetlayer_protocol::forms::answers_problem(&a.answers) {
        return Err((StatusCode::BAD_REQUEST, problem));
    }
    let by = AnsweredBy { person, from: answered_from(&app, &headers).await, at: jiff::Timestamp::now() };
    let action =
        l::SessionAction::FormAnswer { form_id: a.form_id, version: a.version, answers: a.answers, by: Some(by) };
    let done = crate::route::act_as_person(&app, &tenant, &who, &a.to, action).await.map_err(crate::api::rpc_status)?;
    Ok(Json(serde_json::to_value(done).unwrap_or_default()))
}

/// What the person answered from: their device's name, or the service's token name (the dashboard).
async fn answered_from(app: &App, headers: &HeaderMap) -> String {
    if let Ok(Some(device)) = crate::devices::of(app, headers).await {
        return device.label;
    }
    let token = crate::api::bearer(headers);
    match token {
        Some(t) => match crate::db::token_info(&app.db, t).await {
            Ok(Some((_, _, name))) => name,
            _ => "an app".into(),
        },
        None => "an app".into(),
    }
}
