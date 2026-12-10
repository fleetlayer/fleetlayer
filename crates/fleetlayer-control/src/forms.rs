//! `POST /v1/sessions/form-answer`: a person answers a form a plugin put on a session (`meta.forms`: a question its
//! agent asked with `fleetlayer ask`; `fleetlayer_protocol::forms`, sc-10149).
//!
//! Here a person answers, from their own device or the dashboard on their behalf: a node's token never reaches this
//! route. The answer is checked as their `answer` on the session (as
//! a prompt's is, shares included); then it goes to the session's node, which refuses it when the form names someone
//! else and otherwise asks the form's plugin. The first answer to the form's current version is taken; every
//! other device is told who answered.
//!
//! `link/form_answer` ([`from_terminal`]) is the other way in: an answer typed in a session's terminal (Claude Code's
//! Fleetlayer plugin, sc-10596), taken as a message from that session would be and named as from that terminal. A
//! question isn't a security event (Nathan, 7 Dec 2026): the agent asking could skip it anyway.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use fleetlayer_protocol::forms::{AnsweredBy, QuestionAnswer, TerminalAnswer};
use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::RpcError;

use crate::App;
use crate::api::ApiResult;

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostFormAnswer {
    /// The session: `<tab or session ID>@<node>`.
    pub(crate) to: String,
    pub(crate) form_id: String,
    /// The version of the form the person answered (the `version` they were shown).
    pub(crate) version: u32,
    /// One per question; left out to dismiss.
    #[serde(default)]
    pub(crate) answers: Vec<QuestionAnswer>,
    /// Dismiss the question instead of answering it: it leaves every screen and its asker is told.
    #[serde(default)]
    pub(crate) dismiss: bool,
}

pub async fn post_form_answer(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(a): Json<PostFormAnswer>,
) -> ApiResult {
    let done = answer_as(&app, &headers, a).await?;
    Ok(Json(serde_json::to_value(done).unwrap_or_default()))
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostFormTyping {
    /// The session: `<tab or session ID>@<node>`.
    pub(crate) to: String,
    pub(crate) form_id: String,
}

/// `POST /v1/sessions/form-typing`: the signed-in person is typing an answer to a session's question (sc-12196). No
/// content, and no decision recorded: the cards send it every few seconds while someone types. Passed to the session's
/// node, whose questions plugin then holds off `fleetlayer ask cancel` and `--replaces` on that question for a moment,
/// unless the agent says `--force`. A person who may not see the session is refused; an offline node is no error.
pub async fn post_form_typing(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(t): Json<PostFormTyping>,
) -> ApiResult {
    let page = crate::api::Speak::Refused("a page's chat doesn't answer questions");
    let (tenant, who, id) = crate::api::acting_person_by(&app, &headers, "is typing an answer", &t.to, page).await?;
    let Some((session, node)) = crate::route::split_target(&t.to) else {
        return Err((StatusCode::BAD_REQUEST, format!("{} isn't <tab>@<node>", t.to)));
    };
    if !crate::authz::may_see_session(&app, &tenant, &who, &t.to, session).await {
        return Err((StatusCode::FORBIDDEN, format!("you can't see {}", t.to)));
    }
    let typing = fleetlayer_protocol::forms::FormTyping {
        session: session.to_string(),
        form_id: t.form_id,
        // Their name as people know it, which the agent may repeat to them; the handle when they gave none.
        person: crate::people::display_name(&app.db, &id)
            .await
            .ok()
            .flatten()
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| who.strip_prefix("person:").unwrap_or(&who).to_string()),
    };
    let sent = match app.links.peer(&tenant, node).await {
        Some(peer) => peer.notify(l::method::FORM_TYPING, &typing),
        None => false,
    };
    Ok(Json(serde_json::json!({"sent": sent})))
}

/// A person's answer to a form (or its dismissal), as [`post_form_answer`] takes it: Needs you's Done comes here
/// too.
pub(crate) async fn answer_as(
    app: &Arc<App>,
    headers: &HeaderMap,
    a: PostFormAnswer,
) -> Result<l::SessionActed, (StatusCode, String)> {
    let (app, headers) = (app.clone(), headers.clone());
    let started = std::time::Instant::now();
    let page =
        crate::api::Speak::Refused("a page's chat doesn't answer questions: answer it in the app or the dashboard");
    let (tenant, who, person_id) =
        crate::api::acting_person_by(&app, &headers, "answers a question", &a.to, page).await?;
    let person = who.strip_prefix("person:").unwrap_or(&who).to_string();
    // Bounded before anything is recorded; the node checks the answer against its form, and who it's for.
    if let Some(problem) = fleetlayer_protocol::forms::answers_problem(&a.answers) {
        return Err((StatusCode::BAD_REQUEST, problem));
    }
    // The form as the person saw it, for their history (sc-11953), read before the answer takes it away.
    let history = crate::todo_done::form_done(&app, &tenant, &a.to, &a.form_id, &a.answers, a.dismiss).await;
    let by = AnsweredBy { person, from: answered_from(&app, &headers).await, at: jiff::Timestamp::now() };
    let action = l::SessionAction::FormAnswer {
        form_id: a.form_id,
        version: a.version,
        answers: a.answers,
        by: Some(by),
        dismiss: a.dismiss,
    };
    let checked = started.elapsed();
    let done = crate::route::act_as_person(&app, &tenant, &who, &a.to, action).await;
    // How long each part took, so a slow answer says where it waited (sc-10605): the node's part includes the plugin.
    tracing::info!(
        to = %a.to, ok = done.is_ok(), check_ms = checked.as_millis() as u64,
        total_ms = started.elapsed().as_millis() as u64, "a question's answer went to its node"
    );
    let done = done.map_err(crate::api::rpc_status)?;
    if let Some(d) = history.filter(|_| taken(&done)) {
        let via = crate::todo_done::via(&app, &headers).await;
        crate::todo_done::record(&app, &tenant, crate::todo_done::Done { person: person_id, via, ..d }).await;
    }
    Ok(done)
}

/// Whether the node took the answer (the first to this version of the form).
fn taken(done: &l::SessionActed) -> bool {
    done.form.as_ref().is_some_and(|f| f.taken)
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

/// `link/form_answer`: an answer typed in the terminal of one of `node`'s sessions (Claude Code's Fleetlayer plugin,
/// sc-10596), named as the node owner's from that terminal. Checked as a message from that session to the asking one
/// ([`crate::route::answer_from_terminal`]).
pub async fn from_terminal(
    app: &App,
    tenant: &str,
    node: &str,
    a: TerminalAnswer,
) -> Result<l::SessionActed, RpcError> {
    let tab = a.caller.as_str();
    if tab.is_empty() || tab.contains('@') || tab.chars().any(char::is_control) || tab.len() > 128 {
        return Err(RpcError::invalid_params("caller is the tab of the session the answer was typed in, or -"));
    }
    if let Some(problem) = fleetlayer_protocol::forms::answers_problem(&a.answers) {
        return Err(RpcError::invalid_params(problem));
    }
    let caller = format!("{tab}@{node}");
    let history = crate::todo_done::form_done(app, tenant, &a.to, &a.form_id, &a.answers, a.dismiss).await;
    let by = AnsweredBy {
        person: owner_handle(app, tenant, node).await,
        from: terminal_name(&caller, &a.to),
        at: jiff::Timestamp::now(),
    };
    let action = l::SessionAction::FormAnswer {
        form_id: a.form_id,
        version: a.version,
        answers: a.answers,
        by: Some(by),
        dismiss: a.dismiss,
    };
    let done = crate::route::answer_from_terminal(app, tenant, &caller, &a.to, action).await?;
    // In its owner's history, when a person owns the machine (sc-11953).
    if let (Some(d), Ok(Some(crate::people::Owner::Person(id)))) =
        (history.filter(|_| taken(&done)), crate::people::owner_of_node(&app.db, tenant, node).await)
    {
        crate::todo_done::record(app, tenant, crate::todo_done::Done { person: id, via: "terminal".into(), ..d }).await;
    }
    Ok(done)
}

/// Who a terminal's answer is from: the person who owns its machine, or "someone" on a machine nobody owns.
async fn owner_handle(app: &App, tenant: &str, node: &str) -> String {
    if let Ok(Some(crate::people::Owner::Person(id))) = crate::people::owner_of_node(&app.db, tenant, node).await
        && let Ok(Some(handle)) = crate::people::handle_of(&app.db, tenant, &id).await
    {
        return handle;
    }
    "someone".into()
}

/// Where it was typed, as the answer's message says it ("answered by alice from …").
fn terminal_name(caller: &str, to: &str) -> String {
    if caller == to { "this session's terminal".into() } else { format!("the terminal of {caller}") }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_terminal_names_itself_or_the_session_it_is() {
        assert_eq!(super::terminal_name("api@laptop", "api@laptop"), "this session's terminal");
        assert_eq!(super::terminal_name("web@laptop", "api@laptop"), "the terminal of web@laptop");
    }
}
