//! Forms on sessions (`fleetlayer_protocol::forms`, sc-10149): questions a plugin puts to a person on one of this
//! node's sessions, shown on the session's `meta.forms`, and the answers people give from their devices, passed to the
//! plugin that owns each form.
//!
//! The node keeps no forms of its own: a plugin sends all of its forms for a session each time they change, and again
//! when it starts. A question outlives its session: a session with forms stays listed after it ends, and one that ended
//! before the node restarted is listed again, ended, when its plugin sends its forms with its tab
//! (`Registry::set_forms`). Answers reach an ended session's forms too ([`session_of`]).
//!
//! A form's answer comes only from the control plane, for a signed-in person (`act::here`); nothing on a node can give
//! one.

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
    if let Some(tab) = p.tab.as_deref().filter(|t| ext::reserved_session_tab(t) || t.is_empty() || t.len() > 128) {
        return Err(RpcError::invalid_params(format!("tab {tab:?} can't name a session")));
    }
    node.registry.set_forms(&p.session_id, plugin, forms, p.tab.as_deref()).await.map_err(RpcError::refused)
}

/// A session the node no longer lists, listed again, ended, under its old tab, to show its questions.
pub fn ended_for_questions(session_id: &str, tab: &str) -> Session {
    use fleetlayer_protocol::ext::{How, SessionMeta};
    Session {
        session_id: session_id.into(),
        manager: None,
        harness_plugin: None,
        manager_id: None,
        cwd: None,
        title: None,
        updated_at: None,
        meta: SessionMeta { tab: Some(tab.into()), running: Some(false), ..SessionMeta::default() },
        ended: Some(crate::sessions::Ended { at: jiff::Timestamp::now(), how: How::TabClosed }),
        merged: false,
        declared: None,
    }
}

/// Session `session`'s forms with `plugin`'s replaced by `forms` (sorted by when each was asked).
pub fn merged(current: Option<Vec<Form>>, plugin: &str, forms: Vec<Form>) -> Option<Vec<Form>> {
    let mut all: Vec<Form> = current.unwrap_or_default().into_iter().filter(|f| f.plugin != plugin).collect();
    all.extend(forms);
    all.sort_by_key(|f| f.asked_at);
    (!all.is_empty()).then_some(all)
}

/// What a person gave for a form: an answer, or a dismissal.
pub struct Given {
    pub form_id: String,
    pub version: u32,
    pub answers: Vec<QuestionAnswer>,
    pub by: Option<AnsweredBy>,
    pub dismiss: bool,
}

/// The session `name` names for an answer to `form_id`: any session of that ID, running or ended (a question outlives
/// its session), or the one session with that tab holding the form; otherwise why there's none, as for a message.
pub async fn session_of(node: &Node, name: &str, form_id: &str) -> Result<Session, RpcError> {
    let mut found = node.registry.find(name).await;
    if found.len() == 1 {
        return Ok(found.remove(0));
    }
    if found.is_empty() {
        let mut holding: Vec<Session> = node
            .registry
            .all()
            .await
            .into_iter()
            .filter(|s| s.tab() == Some(name) && s.meta.forms.iter().flatten().any(|f| f.id == form_id))
            .collect();
        if holding.len() == 1 {
            return Ok(holding.remove(0));
        }
    }
    crate::deliver::resolve(node, name).await
}

/// A person's answer to a form on `session` (or its dismissal), from the control plane: the form's plugin decides.
pub async fn answer(node: &Node, session: &Session, a: Given, caller: &str) -> Result<SessionActed, RpcError> {
    let Given { form_id, version, mut answers, by, dismiss } = a;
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
    // The person's sealed words opened here, before anything reads the answer (sc-12477). The plugin is told they were
    // sealed, so it never sends them back through the plane (an ended session's resume names the question instead).
    let mut opened = false;
    for (i, a) in answers.iter_mut().enumerate() {
        if let Some(sealed) = a.sealed.take() {
            opened = true;
            if a.text.is_some() {
                return Err(RpcError::invalid_params("a sealed answer's words go only inside it"));
            }
            let (sid, signer) = (&session.session_id, by.id.as_deref());
            a.text =
                crate::sealed_say::open_answer(node, sid, &form_id, version, i, &a.chosen, signer, &sealed).await?;
        }
    }
    if dismiss {
        if !answers.is_empty() {
            return Err(RpcError::invalid_params("a dismissal carries no answers"));
        }
    } else if let Some(problem) = form.answer_problem(&answers) {
        return Err(RpcError::invalid_params(problem));
    }
    let plugin = node
        .plugin(&form.plugin)
        .ok_or_else(|| RpcError::refused(format!("plugin {} isn't configured", form.plugin)))?;
    let peer = plugin.peer().await.ok_or_else(|| RpcError::refused(format!("plugin {} isn't running", form.plugin)))?;
    let session_id = session.session_id.clone();
    let request = FormAnswer { session_id, form_id, version, answers, by, dismiss, sealed: opened };
    let asked = std::time::Instant::now();
    let answered: FormAnswered =
        peer.request_within(ext::method::FORM_ANSWER, &request, Duration::from_secs(20)).await?;
    tracing::info!(
        session = %session.session_id, form = %request.form_id, version, %caller, taken = answered.taken, dismiss,
        reason = ?answered.reason, ended = session.ended.is_some(), plugin_ms = asked.elapsed().as_millis() as u64,
        "a person answered a form"
    );
    Ok(decided(node, session, answered))
}

fn not_taken(reason: &str, answered_by: Option<AnsweredBy>) -> FormAnswered {
    FormAnswered { taken: false, reason: Some(reason.into()), answered_by, note: None }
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
        note: form.note.clone(),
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
            }],
            asked_at: jiff::Timestamp::from_second(at).unwrap(),
            expires_at: None,
            place: None,
            page: None,
            needs: vec![],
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
        r.set_forms("s1", "questions", vec![form("q_1", "questions", 1)], None).await.unwrap();
        let e = r.set_forms("s1", "other", vec![form("q_1", "other", 0)], None).await.unwrap_err();
        assert!(e.contains("plugin questions's"), "{e}");
        assert!(r.set_forms("nope", "questions", vec![], None).await.is_err());
        r.plugin_gone("questions").await;
        assert_eq!(r.get("s1").await.unwrap().meta.forms, None);
    }

    /// A question outlives its session (Nathan, 8 Dec 2026): a session with forms stays listed, ended, however long
    /// ago it ended and whatever its manager lists; one the node doesn't know (it ended before the node restarted) is
    /// listed again, ended, once the session managers have listed theirs; and it comes back running when resumed.
    #[tokio::test]
    async fn a_session_with_questions_stays_listed_after_it_ends_and_after_a_restart() {
        use crate::sessions::{Registry, Role};
        use fleetlayer_protocol::ext::{How, SessionEnded};
        crate::test_watchdog::watch();
        let r = Registry::default();
        let info = |id: &str| {
            let meta = serde_json::json!({"harness": "claude", "tab": "review", "status": "idle", "running": true});
            serde_json::from_value(serde_json::json!({"sessionId": id, "_meta": {"fleetlayer.dev/session": meta}}))
                .unwrap()
        };
        r.replace("herdr", Role::Manager, vec![info("s1")]).await;
        r.set_forms("s1", "questions", vec![form("q_1", "questions", 1)], None).await.unwrap();
        // s1 ended two hours ago.
        let long_ago = jiff::Timestamp::now() - jiff::SignedDuration::from_hours(2);
        r.ended(&SessionEnded { session_id: "s1".into(), at: long_ago, how: How::TabClosed }).await;
        r.replace("herdr", Role::Manager, vec![]).await;
        let s1 = r.get("s1").await.expect("kept while it has a question");
        assert!(!s1.running() && s1.meta.forms.is_some());
        // A tab closed without an ended notice: the manager stops listing it, and it's kept as ended.
        r.replace("herdr", Role::Manager, vec![info("s3")]).await;
        r.set_forms("s3", "questions", vec![form("q_2", "questions", 2)], None).await.unwrap();
        r.replace("herdr", Role::Manager, vec![]).await;
        assert!(r.get("s3").await.is_some_and(|s| s.ended.is_some()), "ended, still listed");

        // A restarted node: nothing listed yet, so a form for a session it doesn't know waits.
        let r = Registry::default();
        let q = || vec![form("q_1", "questions", 1)];
        assert!(r.set_forms("s1", "questions", q(), Some("review")).await.is_err(), "not listed yet");
        r.replace("herdr", Role::Manager, vec![]).await;
        assert!(r.set_forms("s1", "questions", q(), None).await.is_err(), "no tab, nothing to list it as");
        r.set_forms("s1", "questions", q(), Some("review")).await.unwrap();
        let s1 = r.get("s1").await.expect("listed again");
        assert_eq!((s1.tab(), s1.running()), (Some("review"), false));
        r.replace("herdr", Role::Manager, vec![]).await;
        assert!(r.get("s1").await.is_some(), "a manager's list doesn't drop it");
        // Resumed: its manager lists it, running, its questions still on it.
        r.replace("herdr", Role::Manager, vec![info("s1")]).await;
        let s1 = r.get("s1").await.unwrap();
        assert!(s1.running() && s1.meta.forms.is_some());
        // Its questions answered: dropped once its ended time is past.
        r.set_forms("s1", "questions", vec![], None).await.unwrap();
    }

    #[tokio::test]
    async fn a_session_managers_restart_keeps_the_questions() {
        use crate::sessions::{Registry, Role};
        crate::test_watchdog::watch();
        let r = Registry::default();
        let info = |id: &str| {
            let meta = serde_json::json!({"tab": "review", "status": "idle", "running": true});
            serde_json::from_value(serde_json::json!({"sessionId": id, "_meta": {"fleetlayer.dev/session": meta}}))
                .unwrap()
        };
        // A session only its manager reports (no harness plugin), with a question on it.
        r.replace("herdr", Role::Manager, vec![info("s1"), info("s2")]).await;
        r.set_forms("s1", "questions", vec![form("q_1", "questions", 1)], None).await.unwrap();
        r.plugin_gone("herdr").await;
        assert!(r.get("s2").await.is_none(), "nothing kept it");
        assert!(r.get("s1").await.is_some_and(|s| s.meta.forms.is_some()), "kept for its question");
        // herdr back: the session is listed, running, with its question; nobody had to send it again.
        r.replace("herdr", Role::Manager, vec![info("s1")]).await;
        let s1 = r.get("s1").await.unwrap();
        assert!(s1.running() && s1.ended.is_none() && s1.meta.forms.as_ref().is_some_and(|f| f[0].id == "q_1"));
        // The questions plugin's own restart still takes its questions with it (it sends them again when it starts).
        r.plugin_gone("questions").await;
        assert!(r.get("s1").await.unwrap().meta.forms.is_none());
    }
}
