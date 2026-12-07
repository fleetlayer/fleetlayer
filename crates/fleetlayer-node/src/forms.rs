//! Forms on sessions (`fleetlayer_protocol::forms`, sc-10149): questions a plugin puts to a person on one of this
//! node's sessions, shown on the session's `meta.forms`, and the answers people give from their devices, passed to the
//! plugin that owns each form.
//!
//! The node keeps no forms of its own: a plugin sends all of its forms for a session each time they change, and again
//! when it starts. A form's answer comes only from the control plane, for a signed-in person (`act::here`); nothing on
//! a node can give one.

use std::time::Duration;

use fleetlayer_protocol::ext;
use fleetlayer_protocol::forms::{AnsweredBy, Form, FormAnswer, FormAnswered, QuestionAnswer, SessionForms};
use fleetlayer_protocol::link::SessionActed;
use fleetlayer_protocol::rpc::RpcError;

use crate::Node;
use crate::sessions::Session;

/// The most forms one plugin keeps on one session.
pub const MAX_PER_SESSION: usize = 8;

/// `_fleetlayer.dev/session/forms` from plugin `plugin`: its forms for one of this node's sessions, all at once.
pub async fn put(node: &Node, plugin: &str, p: SessionForms) -> Result<(), RpcError> {
    if p.forms.len() > MAX_PER_SESSION {
        return Err(RpcError::invalid_params(format!("at most {MAX_PER_SESSION} forms on one session")));
    }
    let mut forms = p.forms;
    for f in &mut forms {
        if let Some(problem) = f.problem() {
            return Err(RpcError::invalid_params(format!("form {}: {problem}", f.id)));
        }
        f.plugin = plugin.to_string();
    }
    node.registry.set_forms(&p.session_id, plugin, forms).await.map_err(RpcError::refused)
}

/// Session `session`'s forms with `plugin`'s replaced by `forms` (sorted by when each was asked).
pub fn merged(current: Option<Vec<Form>>, plugin: &str, forms: Vec<Form>) -> Option<Vec<Form>> {
    let mut all: Vec<Form> = current.unwrap_or_default().into_iter().filter(|f| f.plugin != plugin).collect();
    all.extend(forms);
    all.sort_by_key(|f| f.asked_at);
    (!all.is_empty()).then_some(all)
}

/// A person's answer to form `form_id` on `session`, from the control plane: the form's plugin decides.
pub async fn answer(
    node: &Node,
    session: &Session,
    form_id: String,
    version: u32,
    answers: Vec<QuestionAnswer>,
    by: Option<AnsweredBy>,
    caller: &str,
) -> Result<SessionActed, RpcError> {
    let Some(by) = by else {
        return Err(RpcError::refused("a form's answer names the person who gave it"));
    };
    let form = session.meta.forms.iter().flatten().find(|f| f.id == form_id);
    let Some(form) = form else {
        return Ok(decided(node, session, not_taken("gone", None)));
    };
    // A question for one person is theirs alone: the node holds the form, and `by` is the plane's.
    if let Some(to) = form.to.as_deref().filter(|to| *to != by.person) {
        return Err(RpcError::refused(format!("this question is for {to}: only they can answer it")));
    }
    if let Some(problem) = form.answer_problem(&answers) {
        return Err(RpcError::invalid_params(problem));
    }
    let plugin = node
        .plugin(&form.plugin)
        .ok_or_else(|| RpcError::refused(format!("plugin {} isn't configured", form.plugin)))?;
    let peer = plugin.peer().await.ok_or_else(|| RpcError::refused(format!("plugin {} isn't running", form.plugin)))?;
    let request = FormAnswer { session_id: session.session_id.clone(), form_id, version, answers, by };
    let asked = std::time::Instant::now();
    let answered: FormAnswered =
        peer.request_within(ext::method::FORM_ANSWER, &request, Duration::from_secs(20)).await?;
    tracing::info!(
        session = %session.session_id, form = %request.form_id, version, %caller, taken = answered.taken,
        reason = ?answered.reason, plugin_ms = asked.elapsed().as_millis() as u64, "a person answered a form"
    );
    Ok(decided(node, session, answered))
}

fn not_taken(reason: &str, answered_by: Option<AnsweredBy>) -> FormAnswered {
    FormAnswered { taken: false, reason: Some(reason.into()), answered_by }
}

fn decided(node: &Node, session: &Session, form: FormAnswered) -> SessionActed {
    SessionActed {
        node: node.name.clone(),
        session_id: session.session_id.clone(),
        tab: session.tab().map(str::to_string),
        done: if form.taken { "taken" } else { "refused" }.into(),
        text: None,
        others: vec![],
        left: vec![],
        unknown: vec![],
        with: vec![],
        sent_first: vec![],
        note: None,
        form: Some(form),
        model: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fleetlayer_protocol::forms::{FormKind, FormOption, FormQuestion};

    fn form(id: &str, plugin: &str, at: i64) -> Form {
        Form {
            id: id.into(),
            version: 1,
            plugin: plugin.into(),
            title: None,
            topic: None,
            priority: None,
            to: None,
            questions: vec![FormQuestion {
                header: String::new(),
                question: "Ship it?".into(),
                kind: FormKind::YesNo,
                options: vec![
                    FormOption { label: "Yes".into(), description: None, preview: None },
                    FormOption { label: "No".into(), description: None, preview: None },
                ],
                recommended: None,
                other: true,
            }],
            asked_at: jiff::Timestamp::from_second(at).unwrap(),
            expires_at: None,
        }
    }

    #[test]
    fn a_plugins_forms_replace_only_its_own() {
        let now = merged(None, "questions", vec![form("q_2", "questions", 2), form("q_1", "questions", 1)]).unwrap();
        assert_eq!(now.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(), ["q_1", "q_2"], "oldest first");
        let now = merged(Some(now), "deck", vec![form("d_1", "deck", 3)]).unwrap();
        assert_eq!(now.len(), 3);
        let now = merged(Some(now), "questions", vec![]).unwrap();
        assert_eq!(now.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(), ["d_1"], "the other plugin's stay");
        assert_eq!(merged(Some(now), "deck", vec![]), None, "none left: nothing on the meta");
    }

    /// A form's ID is its plugin's alone, and a plugin that stops takes its questions with it (sc-10149's review).
    #[tokio::test]
    async fn another_plugins_form_id_is_refused_and_a_stopped_plugins_forms_go() {
        use crate::sessions::{Registry, Role};
        crate::test_watchdog::watch();
        let r = Registry::default();
        let meta = serde_json::json!({"harness": "claude", "tab": "review", "status": "idle", "running": true});
        let info = serde_json::json!({"sessionId": "s1", "title": "review", "_meta": {"fleetlayer.dev/session": meta}});
        r.replace("herdr", Role::Manager, vec![serde_json::from_value(info).unwrap()]).await;
        r.set_forms("s1", "questions", vec![form("q_1", "questions", 1)]).await.unwrap();
        let e = r.set_forms("s1", "other", vec![form("q_1", "other", 0)]).await.unwrap_err();
        assert!(e.contains("plugin questions's"), "{e}");
        assert!(r.set_forms("nope", "questions", vec![]).await.is_err());
        r.plugin_gone("questions").await;
        assert_eq!(r.get("s1").await.unwrap().meta.forms, None);
    }
}
