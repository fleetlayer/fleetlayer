//! A model change and a slash command for a running session (sc-10674): a person's checked as their `attach`, an
//! agent's as its `close` (model) or `command` verb.

use super::tests::start::fleet;
use crate::App;
use crate::route::{act_as_person, act_session};
use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::code;

/// Nathan owns both nodes; Dana is another member. Home agreed the link's `set-model` unless `old`.
async fn people(app: &App, old: bool) {
    let mut ids = vec![];
    for handle in ["nathan", "dana"] {
        let i = crate::people::NewInvite { handle, role: "member", teams: &[], person: None };
        let code = crate::people::invite(&app.db, "default", i, "admin").await.unwrap();
        let who = crate::people::Redeemer::New { display_name: handle };
        ids.push(crate::people::invite_redeem(&app.db, &code, who).await.unwrap().person);
    }
    let owner = crate::people::Owner::Person(ids[0].clone());
    for node in ["home", "laptop"] {
        crate::people::node_owner(&app.db, "default", node, Some(&owner), "admin", "default").await.unwrap();
    }
    crate::authz::store(&app.db, "default", "version: 2\ndefault: allow\nask: []\n").await.unwrap();
    let capabilities = if old { vec![] } else { vec!["set-model".to_string()] };
    let agreed =
        fleetlayer_protocol::contract::Answer { name: "link".into(), version: 1, capabilities, deprecations: vec![] };
    app.links.contracts.lock().await.insert(("default".into(), "home".into()), agreed);
}

fn set_model(model: &str) -> l::SessionAction {
    l::SessionAction::SetModel { model: model.into() }
}

fn from(caller: &str, action: l::SessionAction) -> l::SessionActRequest {
    l::SessionActRequest {
        node: "home".into(),
        session: "review".into(),
        action,
        caller: caller.into(),
        caller_session_id: None,
        justification: None,
        address: None,
    }
}

async fn audit(app: &App) -> Vec<(String, String, String)> {
    sqlx::query_as("SELECT subject, verb, reason FROM audit_log").fetch_all(&app.db).await.unwrap_or_default()
}

/// An agent's or a service's model change is decided as `close` on the session, like a restart; a person's is their
/// `attach`.
#[tokio::test]
async fn an_agents_model_change_is_its_close_and_a_persons_their_attach() {
    let (app, home) = fleet().await;
    people(&app, false).await;
    // A caller that names itself as a person, a service or a plugin is never one.
    for spoof in ["person:nathan", "service:quietdeck", "plugin:a:b", ""] {
        assert!(act_session(&app, "default", "laptop", from(spoof, set_model("fable"))).await.is_err(), "{spoof}");
    }
    // Someone who may not write to it.
    let e = act_as_person(&app, "default", "person:dana", "review@home", set_model("fable")).await.unwrap_err();
    assert!(e.message.contains("You can't chat in"), "{}", e.message);
    assert!(home.served.lock().await.is_empty());

    let done = act_as_person(&app, "default", "person:nathan", "review@home", set_model("fable")).await.unwrap();
    assert_eq!(done.done, "model_set");
    let done = act_session(&app, "default", "laptop", from("planning", set_model("opus"))).await.unwrap();
    assert_eq!(done.done, "model_set");
    let served = home.served.lock().await.clone();
    assert_eq!(served.len(), 2);
    assert_eq!(
        (served[0]["action"].as_str(), served[0]["model"].as_str(), served[0]["caller"].as_str()),
        (Some("set_model"), Some("fable"), Some("person:nathan"))
    );
    assert_eq!(
        (served[1]["model"].as_str(), served[1]["caller"].as_str()),
        (Some("opus"), Some("planning@laptop")),
        "{served:?}"
    );
    let log = audit(&app).await;
    let typed = "typing: open its model menu and choose fable for this session";
    assert!(log.iter().any(|(s, v, r)| s == "person:nathan" && v == "attach" && r == typed), "{log:?}");
    assert!(log.iter().any(|(s, v, _)| s == "planning@laptop" && v == "close"), "{log:?}");

    // A rule that keeps an agent from closing a session keeps it from moving its model too.
    let policy = "version: 2\ndefault: allow\nask: []\ndeny:\n  - { who: \"*@laptop\", can: close }\n";
    crate::authz::store(&app.db, "default", policy).await.unwrap();
    let e = act_session(&app, "default", "laptop", from("planning", set_model("haiku"))).await.unwrap_err();
    assert!(e.message.contains("deny[0]"), "{}", e.message);
    assert_eq!(home.served.lock().await.len(), 2);
}

#[tokio::test]
async fn a_node_too_old_to_change_models_is_named_and_never_asked() {
    let (app, home) = fleet().await;
    people(&app, true).await;
    let e = act_as_person(&app, "default", "person:nathan", "review@home", set_model("fable")).await.unwrap_err();
    assert_eq!(e.code, code::REFUSED);
    assert!(e.message.contains("home runs a Fleetlayer that can't change a running session's model"), "{}", e.message);
    assert!(home.served.lock().await.is_empty());
}

/// A person's slash command is their `attach` (they could type it in its terminal), with no approval asked; an
/// agent's stays the `command` verb, which a rule can deny.
#[tokio::test]
async fn a_persons_slash_command_is_their_attach_and_an_agents_its_own_verb() {
    let (app, home) = fleet().await;
    people(&app, false).await;
    let policy = "version: 2\ndefault: allow\nask: []\ndeny:\n  - { who: \"*@laptop\", can: command }\n";
    crate::authz::store(&app.db, "default", policy).await.unwrap();
    let compact = || l::SessionAction::Command { command: "/compact".into() };
    let e = act_session(&app, "default", "laptop", from("planning", compact())).await.unwrap_err();
    assert!(e.message.contains("deny[0]"), "{}", e.message);
    let e = act_as_person(&app, "default", "person:dana", "review@home", compact()).await.unwrap_err();
    assert!(e.message.contains("You can't chat in"), "{}", e.message);
    assert!(home.served.lock().await.is_empty());

    let done = act_as_person(&app, "default", "person:nathan", "review@home", compact()).await.unwrap();
    assert_eq!(done.done, "typed");
    let served = home.served.lock().await.clone();
    assert_eq!(
        (served[0]["action"].as_str(), served[0]["command"].as_str(), served[0]["caller"].as_str()),
        (Some("command"), Some("/compact"), Some("person:nathan"))
    );
    let log = audit(&app).await;
    assert!(
        log.iter().any(|(s, v, r)| s == "person:nathan" && v == "attach" && r == "typing: type /compact"),
        "{log:?}"
    );
}
