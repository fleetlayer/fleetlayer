//! A person reading a session's transcript through the control plane: its subagents and its images, each checked as
//! their `read` under every name the session goes by, and who they are passed on for the node's own check (sc-10323).

use serde_json::json;

use super::start::fleet;
use crate::App;
use crate::route::{PersonVia, read_transcript, read_transcript_for};
use fleetlayer_protocol::link as l;

/// The session `s1` on home is now the tab `private`, which a rule keeps from nathan.
async fn private_tab_kept_from_nathan(app: &App) {
    crate::db::replace_sessions(&app.db, "default", "home", &[json!({"sessionId": "s1", "meta": {"tab": "private"}})])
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

    let e = read_transcript_for(&app, "default", "person:dana", "review@home", range(), PersonVia::Device)
        .await
        .unwrap_err();
    assert!(e.message.contains("You can't see"), "{}", e.message);
    assert!(home.served.lock().await.is_empty(), "nothing reaches the node for someone who may not read");

    let chunk =
        read_transcript_for(&app, "default", "person:nathan", "review@home", range(), PersonVia::Device).await.unwrap();
    assert_eq!(chunk.format, l::TRANSCRIPT_SUBAGENTS);
    let served = home.served.lock().await.clone();
    assert_eq!((served.len(), &served[0]["subagents"]), (1, &json!(true)));
    assert_eq!(served[0]["caller"], "person:nathan");
    // Who he is goes with it, for the node's own check by ownership (sc-10323); not through a share.
    assert_eq!(served[0]["reader"], json!({"personId": ids[0]}));
    assert!(served[0].get("shared").is_none());

    // The session the node read is also the tab `private`, which a rule keeps from him.
    private_tab_kept_from_nathan(&app).await;
    let e =
        read_transcript_for(&app, "default", "person:nathan", "s1@home", range(), PersonVia::Device).await.unwrap_err();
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

    let e = read_transcript_for(&app, "default", "person:dana", "review@home", range(), PersonVia::Device)
        .await
        .unwrap_err();
    assert!(e.message.contains("You can't see"), "{}", e.message);
    assert!(home.served.lock().await.is_empty(), "nothing reaches the node for someone who may not read");

    read_transcript_for(&app, "default", "person:nathan", "review@home", range(), PersonVia::Device).await.unwrap();
    let served = home.served.lock().await.clone();
    assert_eq!((served.len(), &served[0]["image"]["path"]), (1, &json!("/tmp/shot.png")));

    // The session the node read is also the tab `private`, which a rule keeps from him.
    private_tab_kept_from_nathan(&app).await;
    let e =
        read_transcript_for(&app, "default", "person:nathan", "s1@home", range(), PersonVia::Device).await.unwrap_err();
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
        for_person: None,
    };
    let e = read_transcript(&app, "default", "laptop", r).await.unwrap_err();
    assert!(e.message.contains("person's device"), "{}", e.message);
    assert_eq!(home.served.lock().await.len(), before);
}

/// The dashboard reading through its own node for a signed-in person (sc-10439): only a plugin the policy names in
/// `act_for_people`, decided as that person's `read`, audited, and passed on as the plugin with who it reads for.
#[tokio::test]
async fn a_plugin_reads_for_a_person_only_where_the_policy_names_it() {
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
    let read = |caller: &str, person: &str| l::TranscriptRead {
        node: "home".into(),
        session: "review".into(),
        range: l::TranscriptRange { lines: Some(1), ..Default::default() },
        caller: caller.into(),
        caller_session_id: None,
        justification: None,
        address: None,
        for_person: Some(person.into()),
    };
    crate::authz::store(&app.db, "default", "version: 2\ndefault: allow\nask: []\n").await.unwrap();
    let e = read_transcript(&app, "default", "laptop", read("plugin:dashboard", &ids[0])).await.unwrap_err();
    assert!(e.message.contains("act_for_people"), "not named: {}", e.message);
    assert_eq!(e.data.as_ref().map(|d| d["reason"].clone()), Some(serde_json::json!("not_set_up")));

    let named = "version: 2\ndefault: allow\nask: []\nact_for_people: [\"plugin:dashboard@laptop\"]\n";
    crate::authz::store(&app.db, "default", named).await.unwrap();
    for (caller, from) in [("plugin:other", "laptop"), ("plugin:dashboard", "home"), ("review", "laptop")] {
        let e = read_transcript(&app, "default", from, read(caller, &ids[0])).await.unwrap_err();
        assert!(e.message.contains("act_for_people"), "{caller}@{from}: {}", e.message);
    }
    assert!(home.served.lock().await.is_empty(), "nothing reaches the node");

    read_transcript(&app, "default", "laptop", read("plugin:dashboard", &ids[0])).await.unwrap();
    let served = home.served.lock().await.clone();
    assert_eq!(served[0]["caller"], "plugin:dashboard@laptop", "the plugin's own read, for its node's key");
    assert_eq!(served[0]["reader"], json!({"personId": ids[0]}));
    assert!(served[0].get("delegate").is_none());

    // Decided as the person: a rule keeping the session from her keeps it from the dashboard reading for her.
    let kept = format!("{named}deny:\n  - {{ who: \"person:dana\", can: read, to: [\"review@home\"] }}\n");
    crate::authz::store(&app.db, "default", &kept).await.unwrap();
    let e = read_transcript(&app, "default", "laptop", read("plugin:dashboard", &ids[1])).await.unwrap_err();
    assert!(e.message.contains("You can't see"), "{}", e.message);
    let e = read_transcript(&app, "default", "laptop", read("plugin:dashboard", "p_nobody")).await.unwrap_err();
    assert!(e.message.contains("isn't a member"), "{}", e.message);
}

/// `act_for_people` names one plugin on one node, never a pattern.
#[test]
fn act_for_people_takes_one_plugin_on_one_node() {
    let p =
        |list: &str| crate::policy::Compiled::parse(&format!("version: 2\ndefault: deny\nact_for_people: {list}\n"));
    assert!(p("[\"plugin:dashboard@laptop\"]").unwrap().acts_for_people("plugin:dashboard@laptop"));
    for bad in ["[\"plugin:dashboard@*\"]", "[\"plugin:*@laptop\"]", "[\"review@laptop\"]", "[\"person:nathan\"]"] {
        assert!(p(bad).is_err(), "{bad}");
    }
}

/// The dashboard's node asks before it opens a person's sealed summaries (`link/act_for`, sc-10505): refused, with
/// `not_set_up`, until the policy names the plugin on that node in `act_for_people`; then allowed, and audited once
/// a day for each plugin and person however often it's asked.
#[tokio::test]
async fn opening_summaries_for_a_person_needs_act_for_people_and_is_audited_once_a_day() {
    let (app, _home) = fleet().await;
    let i = crate::people::NewInvite { handle: "nathan", role: "member", teams: &[], person: None };
    let code = crate::people::invite(&app.db, "default", i, "admin").await.unwrap();
    let who = crate::people::Redeemer::New { display_name: "nathan" };
    let id = crate::people::invite_redeem(&app.db, &code, who).await.unwrap().person;
    let act_for = crate::route::acting_for_daily;
    crate::authz::store(&app.db, "default", "version: 2\ndefault: allow\nask: []\n").await.unwrap();
    let e = act_for(&app, "default", "plugin:dashboard@laptop", &id).await.unwrap_err();
    assert_eq!(e.data.as_ref().map(|d| d["reason"].clone()), Some(json!("not_set_up")));

    let named = "version: 2\ndefault: allow\nask: []\nact_for_people: [\"plugin:dashboard@laptop\"]\n";
    crate::authz::store(&app.db, "default", named).await.unwrap();
    assert!(act_for(&app, "default", "plugin:dashboard@home", &id).await.is_err(), "another node's plugin");
    for _ in 0..3 {
        assert_eq!(act_for(&app, "default", "plugin:dashboard@laptop", &id).await.unwrap(), "person:nathan");
    }
    let audited: Vec<(String,)> =
        sqlx::query_as("SELECT target FROM audit_log WHERE verb = 'act_for'").fetch_all(&app.db).await.unwrap();
    assert_eq!(audited, vec![("person:nathan".to_string(),)], "once, however often it's asked");
}
