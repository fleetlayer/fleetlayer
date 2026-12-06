//! A person reading a session's transcript through the control plane: its subagents and its images, each checked as
//! their `read` under every name the session goes by, and who they are passed on for the node's own check (sc-10323).

use serde_json::json;

use super::start::fleet;
use crate::route::{read_transcript, read_transcript_as_person};
use crate::App;
use fleetlayer_protocol::link as l;

/// The session `s1` on home is now the tab `private`, which a rule keeps from nathan.
async fn private_tab_kept_from_nathan(app: &App) {
    crate::db::replace_sessions(
        &app.db,
        "default",
        "home",
        &[json!({"sessionId": "s1", "meta": {"tab": "private"}})],
    )
    .await
    .unwrap();
    let policy = "version: 2\ndefault: allow\nask: []\ndeny:\n  - { who: \"person:nathan\", can: read, to: [\"private@home\"] }\n";
    crate::authz::store(&app.db, "default", policy).await.unwrap();
}

/// A session's subagents are its transcript's to read: refused without `read` before the node hears of it,
/// and refused when the session the node answered for goes by a name the person may not read.
#[tokio::test]
async fn a_sessions_subagents_are_listed_only_for_someone_who_may_read_it() {
    let (app, home) = fleet().await;
    let mut ids = vec![];
    for handle in ["nathan", "dana"] {
        let i = crate::people::NewInvite { handle, role: "member", teams: &[], person: None };
        let code = crate::people::invite(&app.db, "default", i, "admin").await.unwrap();
        let who = crate::people::Redeemer::New { display_name: handle };
        ids.push(crate::people::invite_redeem(&app.db, &code, who).await.unwrap().person);
    }
    let owner = crate::people::Owner::Person(ids[0].clone());
    crate::people::node_owner(&app.db, "default", "home", Some(&owner), "admin", "default").await.unwrap();
    crate::authz::store(&app.db, "default", "version: 2\ndefault: allow\nask: []\n").await.unwrap();
    let range = || l::TranscriptRange { subagents: Some(true), lines: Some(1), ..Default::default() };

    let e = read_transcript_as_person(&app, "default", "person:dana", "review@home", range()).await.unwrap_err();
    assert!(e.message.contains("You can't see"), "{}", e.message);
    assert!(home.served.lock().await.is_empty(), "nothing reaches the node for someone who may not read");

    let chunk = read_transcript_as_person(&app, "default", "person:nathan", "review@home", range()).await.unwrap();
    assert_eq!(chunk.format, l::TRANSCRIPT_SUBAGENTS);
    let served = home.served.lock().await.clone();
    assert_eq!((served.len(), &served[0]["subagents"]), (1, &json!(true)));
    assert_eq!(served[0]["caller"], "person:nathan");
    // Who he is goes with it, for the node's own check by ownership (sc-10323); not through a share.
    assert_eq!(served[0]["reader"], json!({"personId": ids[0]}));
    assert!(served[0].get("shared").is_none());

    // The session the node read is also the tab `private`, which a rule keeps from him.
    private_tab_kept_from_nathan(&app).await;
    let e = read_transcript_as_person(&app, "default", "person:nathan", "s1@home", range()).await.unwrap_err();
    assert!(e.message.contains("You can't see"), "{}", e.message);
}

/// An image is its conversation's to read: refused without `read` before the node hears of it, and refused
/// when the session the node answered for goes by a name the person may not read. Never through an agent's
/// read.
#[tokio::test]
async fn an_image_is_read_only_by_someone_who_may_read_the_session_under_every_name() {
    let (app, home) = fleet().await;
    let mut ids = vec![];
    for handle in ["nathan", "dana"] {
        let i = crate::people::NewInvite { handle, role: "member", teams: &[], person: None };
        let code = crate::people::invite(&app.db, "default", i, "admin").await.unwrap();
        let who = crate::people::Redeemer::New { display_name: handle };
        ids.push(crate::people::invite_redeem(&app.db, &code, who).await.unwrap().person);
    }
    let owner = crate::people::Owner::Person(ids[0].clone());
    crate::people::node_owner(&app.db, "default", "home", Some(&owner), "admin", "default").await.unwrap();
    crate::authz::store(&app.db, "default", "version: 2\ndefault: allow\nask: []\n").await.unwrap();
    let range = || l::TranscriptRange {
        image: Some(l::ImageAsk { at: 0, path: "/tmp/shot.png".into() }),
        ..Default::default()
    };

    let e = read_transcript_as_person(&app, "default", "person:dana", "review@home", range()).await.unwrap_err();
    assert!(e.message.contains("You can't see"), "{}", e.message);
    assert!(home.served.lock().await.is_empty(), "nothing reaches the node for someone who may not read");

    read_transcript_as_person(&app, "default", "person:nathan", "review@home", range()).await.unwrap();
    let served = home.served.lock().await.clone();
    assert_eq!((served.len(), &served[0]["image"]["path"]), (1, &json!("/tmp/shot.png")));

    // The session the node read is also the tab `private`, which a rule keeps from him.
    private_tab_kept_from_nathan(&app).await;
    let e = read_transcript_as_person(&app, "default", "person:nathan", "s1@home", range()).await.unwrap_err();
    assert!(e.message.contains("You can't see"), "{}", e.message);

    // An agent's read of another node's transcript can't carry an image.
    let before = home.served.lock().await.len();
    let r = l::TranscriptRead {
        node: "home".into(),
        session: "review".into(),
        range: range(),
        caller: "planning".into(),
        caller_session_id: None,
        justification: None,
        address: None,
    };
    let e = read_transcript(&app, "default", "laptop", r).await.unwrap_err();
    assert!(e.message.contains("person's device"), "{}", e.message);
    assert_eq!(home.served.lock().await.len(), before);
}
