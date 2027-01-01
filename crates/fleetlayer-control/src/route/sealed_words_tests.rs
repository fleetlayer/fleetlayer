//! On a plane or node that seals, a person's words to a session stay off the audit log (sc-11991): what they said and
//! how they answered is recorded by kind and size, before the node types it, as everything typed is.

use super::tests::start::fleet;
use crate::App;
use crate::route::act_as_person;
use fleetlayer_protocol::link as l;

const WORDS: &str = "the launch codes are 0000";

/// Nathan owns home, where everything is allowed; `seal` makes home seal its own names.
async fn nathan(app: &App, seal: bool) {
    let i = crate::people::NewInvite { handle: "nathan", role: "member", teams: &[], person: None };
    let code = crate::people::invite(&app.db, "default", i, "admin").await.unwrap();
    let who = crate::people::Redeemer::New { display_name: "nathan" };
    let id = crate::people::invite_redeem(&app.db, &code, who).await.unwrap().person;
    let owner = crate::people::Owner::Person(id);
    crate::people::node_owner(&app.db, "default", "home", Some(&owner), "admin", "default").await.unwrap();
    crate::authz::store(&app.db, "default", "version: 2\ndefault: allow\nask: []\n").await.unwrap();
    crate::authz::record_node_sealing(&app.db, "default", "home", seal).await.unwrap();
}

fn say() -> l::SessionAction {
    serde_json::from_value(serde_json::json!({"action": "say", "text": WORDS})).unwrap()
}

fn answer() -> l::SessionAction {
    l::SessionAction::Answer {
        prompt: "p1".into(),
        answers: vec![fleetlayer_protocol::ext::PromptAnswer { text: Some(WORDS.into()), ..Default::default() }],
    }
}

fn form() -> l::SessionAction {
    l::SessionAction::FormAnswer {
        form_id: "f1".into(),
        version: 2,
        answers: vec![fleetlayer_protocol::forms::QuestionAnswer { chosen: vec![], text: Some(WORDS.into()) }],
        by: None,
        dismiss: false,
    }
}

async fn reasons(app: &App) -> Vec<String> {
    sqlx::query_scalar("SELECT reason FROM audit_log").fetch_all(&app.db).await.unwrap_or_default()
}

#[tokio::test]
async fn a_sealing_nodes_say_answer_and_form_answer_leave_no_words_in_the_audit_log() {
    let (app, _home) = fleet().await;
    nathan(&app, true).await;
    for action in [say(), answer(), form()] {
        let _ = act_as_person(&app, "default", "person:nathan", "review@home", action).await;
    }
    let log = reasons(&app).await;
    assert!(!log.iter().any(|r| r.contains("launch codes")), "{log:?}");
    let typed = |s: &str| log.iter().any(|r| r == &format!("typing: {s}"));
    assert!(typed(&format!("say {} characters (sealed: not kept here)", WORDS.len())), "{log:?}");
    assert!(typed("answer prompt p1 with 1 answer (sealed: not kept here)"), "{log:?}");
    assert!(typed("answer form f1 (version 2) with 1 answer (sealed: not kept here)"), "{log:?}");
}

#[tokio::test]
async fn where_nothing_is_sealed_the_words_stay_on_record() {
    let (app, _home) = fleet().await;
    nathan(&app, false).await;
    act_as_person(&app, "default", "person:nathan", "review@home", say()).await.unwrap();
    let log = reasons(&app).await;
    assert!(log.iter().any(|r| r == &format!("typing: say \"{WORDS}\"")), "{log:?}");
}

#[test]
fn a_sealed_start_binds_its_first_prompt_by_a_keyed_hash_and_shows_only_its_length() {
    use sha2::Digest;
    let mut t: l::SessionStart =
        serde_json::from_value(serde_json::json!({"node": "home", "caller": "planning", "tab": "x"})).unwrap();
    t.spec.prompt = Some("yes".into());
    let plain = hex::encode(sha2::Sha256::digest(b"yes"));
    let (open_hash, open_detail) = super::start_spec::start_spec_sealed(&t, None, false);
    assert!(open_detail.contains(&plain[..12]), "{open_detail}");
    let (hash, detail) = super::start_spec::start_spec_sealed(&t, None, true);
    assert!(detail.ends_with("first prompt of 3 bytes"), "{detail}");
    assert_ne!(hash, open_hash, "a guessed prompt's plain hash doesn't match");
    assert_eq!(
        super::start_spec::start_spec_sealed(&t, None, true).0,
        hash,
        "the same start is bound the same within a run"
    );
}

/// Hosted audit's LOW on #722: a node that seals its own names, on a plane that doesn't, binds a start's first prompt
/// the sealed way too, as a say to that node is recorded.
#[tokio::test]
async fn a_start_on_a_node_that_seals_its_own_names_is_bound_the_sealed_way() {
    let (app, _home) = fleet().await;
    nathan(&app, false).await;
    let mut t: l::SessionStart =
        serde_json::from_value(serde_json::json!({"node": "home", "caller": "planning", "tab": "x"})).unwrap();
    t.spec.prompt = Some("yes".into());
    let (_, open) = super::start_spec_on(&app, "default", &t, None).await;
    assert!(open.contains("(sha256 "), "{open}");
    crate::authz::record_node_sealing(&app.db, "default", "home", true).await.unwrap();
    let (hash, detail) = super::start_spec_on(&app, "default", &t, None).await;
    assert!(detail.ends_with("first prompt of 3 bytes"), "{detail}");
    assert_eq!(hash, super::start_spec::start_spec_sealed(&t, None, true).0);
}
