//! A resume of an ended session the plane lists no more is decided under the tab its node says it had (sc-12076).

use serde_json::json;

use super::tests::start::fleet;
use super::*;

async fn agrees(app: &App, yes: bool) {
    let capabilities = if yes { vec!["session-tab".to_string()] } else { vec![] };
    let answer =
        fleetlayer_protocol::contract::Answer { name: "link".into(), version: 1, capabilities, deprecations: vec![] };
    app.links.contracts.lock().await.insert(("default".into(), "home".into()), answer);
}

fn resume(id: &str) -> l::SessionStart {
    l::SessionStart {
        node: "home".into(),
        spec: l::StartSpec { resume: Some(id.into()), cwd: Some("/srv/app".into()), ..Default::default() },
        caller: "runner".into(),
        caller_session_id: None,
        justification: None,
        tier: None,
        address: None,
        prompt_sealed: false,
    }
}

/// A caller that may start the session's own tab (and nothing else, read included) resumes an ended session the plane
/// has no tab for: the node names its tab, so it's resumed under that name and needs no read; without the node's word
/// (an older node, or a tab that can't be a session's name) it still needs read and close, as before.
#[tokio::test]
async fn a_resume_of_a_session_only_its_node_remembers_goes_under_its_own_tab() {
    let (app, home) = fleet().await;
    let policy = "version: 2\ndefault: deny\nask: []\nallow:\n  - { who: \"runner@laptop\", can: start, to: [\"emreach@home\", \"id-*@home\", \"plugin:runner@home\"] }\n";
    crate::authz::store(&app.db, "default", policy).await.unwrap();
    // An older node: no word asked, so today's rule.
    agrees(&app, false).await;
    let e = start_session(&app, "default", "laptop", resume("id-ended")).await.unwrap_err();
    assert!(e.message.contains("takes it over"), "{}", e.message);
    assert!(home.served.lock().await.is_empty(), "nothing asked or started: {:?}", home.served.lock().await);
    // A node that answers: started under the tab it had, and nothing else checked.
    agrees(&app, true).await;
    start_session(&app, "default", "laptop", resume("id-ended")).await.unwrap();
    let served = home.served.lock().await.clone();
    assert_eq!(served.len(), 2, "{served:?}");
    assert_eq!(served[0], json!({"sessionId": "id-ended"}));
    assert_eq!(served[1]["tab"], "emreach", "{served:?}");
    // The name it goes by is checked as well as its ID: a deny on the tab holds.
    let deny = format!("{policy}deny:\n  - {{ who: \"runner@laptop\", can: start, to: [\"emreach@home\"] }}\n");
    crate::authz::store(&app.db, "default", &deny).await.unwrap();
    assert!(start_session(&app, "default", "laptop", resume("id-ended")).await.is_err());
    crate::authz::store(&app.db, "default", policy).await.unwrap();
    // A tab that can't be a session's name counts as none, and one the node doesn't know as well.
    // A wildcard's shape never becomes a session's name either (`*@home` is a pattern and the pair approvals' subject).
    for id in ["id-sneaky", "id-star", "id-spaced", "id-dash", "id-gone"] {
        let e = start_session(&app, "default", "laptop", resume(id)).await.unwrap_err();
        assert!(e.message.contains("takes it over"), "{id}: {}", e.message);
    }
    assert_eq!(home.served.lock().await.len(), 7, "asked once each, nothing started");
}

/// The questions plugin resumes an ended session with the answer as its first prompt (sc-12302): under the session's own
/// tab that needs `start` and `message` of it, the rule its docs give, and neither `close` nor `read`. Without
/// `message`, the first prompt is refused.
#[tokio::test]
async fn the_questions_plugin_resumes_with_start_and_message_alone() {
    let (app, home) = fleet().await;
    agrees(&app, true).await;
    let answered = || {
        let mut t = resume("id-asked");
        t.caller = "plugin:questions".into();
        t.spec.prompt = Some("Your question q_1 was answered: yes".into());
        t
    };
    let only_start = "version: 2\ndefault: deny\nask: []\nallow:\n  - { who: \"plugin:questions@home\", can: [start], to: \"*@home\" }\n";
    crate::authz::store(&app.db, "default", only_start).await.unwrap();
    let e = start_session(&app, "default", "home", answered()).await.unwrap_err();
    assert!(e.message.contains("first prompt is a message"), "{}", e.message);
    let documented = "version: 2\ndefault: deny\nask: []\nallow:\n  - { who: \"plugin:questions@home\", can: [start, message], to: \"*@home\" }\n";
    crate::authz::store(&app.db, "default", documented).await.unwrap();
    start_session(&app, "default", "home", answered()).await.unwrap();
    let served = home.served.lock().await.clone();
    let started = served.last().unwrap();
    assert_eq!(started["tab"], "asker", "{served:?}");
    assert_eq!(started["resume"], "id-asked", "{served:?}");
}
