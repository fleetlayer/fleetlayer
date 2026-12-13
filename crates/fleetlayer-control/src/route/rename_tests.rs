//! A person renames a session's tab (sc-12754): checked as their `close` on it and their `start` on the new name.

use super::tests::start::fleet;
use crate::App;
use crate::route::{act_as_person, act_session};
use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::code;
use serde_json::json;

/// Nathan owns both nodes; Dana is another member. Home agreed the link's `rename` unless `old`.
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
    let capabilities = if old { vec![] } else { vec!["rename".to_string()] };
    let agreed =
        fleetlayer_protocol::contract::Answer { name: "link".into(), version: 1, capabilities, deprecations: vec![] };
    app.links.contracts.lock().await.insert(("default".into(), "home".into()), agreed);
}

fn rename(tab: &str) -> l::SessionAction {
    l::SessionAction::Rename { tab: tab.into() }
}

async fn audit(app: &App) -> Vec<(String, String, String)> {
    sqlx::query_as("SELECT subject, verb, reason FROM audit_log").fetch_all(&app.db).await.unwrap_or_default()
}

#[tokio::test]
async fn a_person_renames_a_session_and_its_on_record() {
    let (app, home) = fleet().await;
    people(&app, false).await;
    let done = act_as_person(&app, "default", "person:nathan", "review@home", rename("deploy")).await.unwrap();
    assert_eq!(done.node, "home");
    let served = home.served.lock().await.clone();
    assert_eq!(
        (served[0]["action"].as_str(), served[0]["tab"].as_str(), served[0]["caller"].as_str()),
        (Some("rename"), Some("deploy"), Some("person:nathan"))
    );
    let log = audit(&app).await;
    let typed = "typing: rename it to \"deploy\"";
    assert!(log.iter().any(|(s, v, r)| s == "person:nathan" && v == "close" && r == typed), "{log:?}");
}

/// Only a person: an agent, a node or anything naming itself a person is refused before the node hears of it.
#[tokio::test]
async fn nobody_but_a_signed_in_person_renames_a_session() {
    let (app, home) = fleet().await;
    people(&app, false).await;
    for caller in ["planning", "person:nathan", "service:quietdeck", ""] {
        let req = l::SessionActRequest {
            node: "home".into(),
            session: "review".into(),
            action: rename("deploy"),
            caller: caller.into(),
            caller_session_id: None,
            justification: None,
            address: None,
        };
        assert!(act_session(&app, "default", "laptop", req).await.is_err(), "{caller}");
    }
    // Dana may not close Nathan's sessions.
    assert!(act_as_person(&app, "default", "person:dana", "review@home", rename("deploy")).await.is_err());
    assert!(home.served.lock().await.is_empty());
}

/// The policy decides by a session's name, so the new name is decided as a start of it: a rule that keeps the person
/// from starting `deploy@home` keeps them from renaming a session to it.
#[tokio::test]
async fn a_name_the_person_may_not_start_is_refused() {
    let (app, home) = fleet().await;
    people(&app, false).await;
    let policy = "version: 2\ndefault: allow\nask: []\ndeny:\n  - { who: \"person:nathan\", can: start, to: [\"deploy@home\"] }\n";
    crate::authz::store(&app.db, "default", policy).await.unwrap();
    let e = act_as_person(&app, "default", "person:nathan", "review@home", rename("deploy")).await.unwrap_err();
    assert!(e.message.contains("can't start a session on deploy on home"), "{}", e.message);
    assert!(act_as_person(&app, "default", "person:nathan", "review@home", rename("docs")).await.is_ok());
    assert_eq!(home.served.lock().await.len(), 1);
}

#[tokio::test]
async fn a_bad_name_a_name_in_use_and_an_old_node_are_refused_before_the_node_is_asked() {
    let (app, home) = fleet().await;
    people(&app, false).await;
    for bad in ["-rf", "person:nathan", "a@b", ""] {
        let e = act_as_person(&app, "default", "person:nathan", "review@home", rename(bad)).await.unwrap_err();
        assert_eq!(e.code, code::INVALID_PARAMS, "{bad}: {}", e.message);
    }
    let sessions =
        [json!({"sessionId": "s1", "meta": {"tab": "review"}}), json!({"sessionId": "s2", "meta": {"tab": "deploy"}})];
    crate::db::replace_sessions(&app.db, "default", "home", &sessions).await.unwrap();
    let e = act_as_person(&app, "default", "person:nathan", "review@home", rename("deploy")).await.unwrap_err();
    assert_eq!(e.code, code::BUSY);
    assert_eq!(e.data.unwrap()["reason"], "name_taken");
    assert!(home.served.lock().await.is_empty());

    let (app, home) = fleet().await;
    people(&app, true).await;
    let e = act_as_person(&app, "default", "person:nathan", "review@home", rename("deploy")).await.unwrap_err();
    assert!(e.message.contains("home runs a Fleetlayer that can't rename sessions"), "{}", e.message);
    assert!(home.served.lock().await.is_empty());
}

#[tokio::test]
async fn requests_waiting_under_the_old_name_are_withdrawn_and_nothing_else() {
    let (app, _home) = fleet().await;
    sqlx::query(
        "INSERT INTO approvals (tenant, id, subject, verb, target, status, hold_ms, created_at)
         VALUES ('default', 'ap_old', 'planning@home', 'use_tool', 'tool:db@home', 'pending', 3600000, 0),
                ('default', 'ap_granted', 'planning@home', 'start', '-@home', 'approved', 3600000, 0),
                ('default', 'ap_other', 'review@home', 'use_tool', 'tool:db@home', 'pending', 3600000, 0)",
    )
    .execute(&app.db)
    .await
    .unwrap();
    assert_eq!(crate::approvals::withdraw_renamed(&app.db, "default", "planning@home").await.unwrap(), 1);
    let statuses: Vec<(String, String)> =
        sqlx::query_as("SELECT id, status FROM approvals ORDER BY id").fetch_all(&app.db).await.unwrap();
    assert_eq!(
        statuses,
        [("ap_granted", "approved"), ("ap_old", "withdrawn"), ("ap_other", "pending")]
            .map(|(a, b)| (a.to_string(), b.to_string()))
    );
}
