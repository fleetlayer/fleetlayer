//! Taking over a session's browser tab from a person's device (sc-9817), found by the session's ID as its node vouched
//! for it (sc-10111).

use super::start::fleet;
use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::RpcError;

/// A person takes over a session's browser tab (sc-9817) only when the session has a browser open, as their own
/// attach (never through a share) and use of that browser, always with a strong approval of that one view;
/// one view a tab, and the view ends with the session's browser connection.
#[tokio::test]
async fn a_browser_tab_is_taken_over_with_an_approval_of_that_view() {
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
    // The sessions on home, each with the ID its node vouches for when it opens a browser (`running_tool`).
    let s = |tab: &str| serde_json::json!({"sessionId": format!("id-{tab}"), "meta": {"tab": tab}});
    crate::db::replace_sessions(&app.db, "default", "home", &[s("review"), s("other"), s("twice")]).await.unwrap();
    let r = |session: &str| crate::browser_view::ViewRequest { session: session.into(), browser: None };
    let id_of = |who: &str| if who == "person:nathan" { ids[0].clone() } else { ids[1].clone() };
    let open_on = |device: &'static str, who: &'static str, req: crate::browser_view::ViewRequest| {
        let (app, id) = (app.clone(), id_of(who));
        async move {
            let on = crate::browser_view::OnDevice { id: device, person_id: &id, label: "phone" };
            Box::pin(crate::browser_view::open(&app, "default", who, on, &req)).await
        }
    };
    let open = |who: &'static str, req: crate::browser_view::ViewRequest| open_on("dev1", who, req);
    let request_in = |e: &RpcError| -> String {
        let id = e.message.split("request ").nth(1).unwrap_or_else(|| panic!("{}", e.message));
        id.split(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap().to_string()
    };
    let e = open("person:nathan", r("review@home")).await.unwrap_err();
    assert!(e.message.contains("has no browser open"), "{}", e.message);
    let e = open("person:nathan", r("tool:x@home")).await.unwrap_err();
    assert_eq!(e.code, fleetlayer_protocol::rpc::code::INVALID_PARAMS);
    // Only a tool its node reports as a browser, and never another kind of stream the session has open.
    let tool = |name: &str, browser: bool| l::ToolInfo { name: name.into(), browser, ..Default::default() };
    app.links
        .tools
        .lock()
        .await
        .insert(("default".into(), "home".into()), vec![tool("browser", true), tool("notes", false)]);
    app.streams.running_tool("notes-stream", "default", "review@home", "notes", "home").await;
    app.streams.running_tool("term-stream", "default", "review@home", "terminal:review", "home").await;
    let e = open("person:nathan", r("review@home")).await.unwrap_err();
    assert!(e.message.contains("has no browser open"), "{}", e.message);
    app.streams.running_tool("tool-stream-1", "default", "review@home", "browser", "home").await;
    // Dana can't take over Nathan's session: told so in the same words whatever it's doing.
    let e = open("person:dana", r("review@home")).await.unwrap_err();
    assert_eq!(e.message, "you can't take over review@home's browser tab");
    let e = open("person:dana", r("nothing@home")).await.unwrap_err();
    assert_eq!(e.message, "you can't take over nothing@home's browser tab");
    // Nathan may, but a takeover always asks, for this one view, even with no ask rule.
    let e = open("person:nathan", r("review@home")).await.unwrap_err();
    assert!(e.message.contains("waiting for the person to approve request"), "{}", e.message);
    let id =
        e.message.split("request ").nth(1).unwrap().split(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap();
    let (strong, detail, decider): (i64, String, Option<String>) =
        sqlx::query_as("SELECT strong, detail, owner FROM approvals WHERE id = ?")
            .bind(id)
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(strong, 1, "a strong approval");
    assert!(detail.contains("take over review@home's browser tab (browser on home) on your device phone"), "{detail}");
    assert_eq!(decider.as_deref(), Some("person:nathan"), "the person approves it themselves (sc-10109)");
    crate::approvals::decide(&app.db, "default", id, true, None, "person:nathan").await.unwrap();
    let opened = open("person:nathan", r("review@home")).await.unwrap();
    assert_eq!(opened["browser"], "browser@home");
    assert!(opened["until"].as_i64().unwrap() <= crate::db::now_ms() + l::BROWSER_VIEW_FOR_MS);
    let served = home.served.lock().await.clone();
    let serve = served.iter().find(|p| p["toolStreamId"] == "tool-stream-1").expect("the node was asked");
    assert_eq!((serve["person"].as_str(), serve["caller"].as_str()), (Some("person:nathan"), Some("review@home")));
    assert_eq!(serve["streamId"], opened["streamId"]);
    // Both ends are told the same view, for their handshake.
    assert_eq!((serve["tenant"].as_str(), opened["tenant"].as_str()), (Some("default"), Some("default")));
    assert_eq!(opened["session"], serve["caller"]);
    assert_eq!(
        (opened["personId"].as_str(), serve["personId"].as_str()),
        (Some(ids[0].as_str()), Some(ids[0].as_str()))
    );
    // One tab has one view, refused before anyone is asked to approve another.
    let e = open("person:nathan", r("review@home")).await.unwrap_err();
    assert_eq!(e.message, "someone is already using that browser tab");
    let waiting: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM approvals WHERE status = 'pending'").fetch_one(&app.db).await.unwrap();
    assert_eq!(waiting, 0, "nothing asked for a view that can't be made");
    assert_eq!(app.streams.views("default").await.len(), 1);
    let log: Vec<(String, String)> =
        sqlx::query_as("SELECT verb, reason FROM audit_log WHERE subject = 'person:nathan'")
            .fetch_all(&app.db)
            .await
            .unwrap();
    assert!(
        log.iter().any(|(v, r)| v == "browser.view" && r == "taking over its browser tab (browser on home)"),
        "{log:?}"
    );
    // The session's browser connection closes: its view goes with it.
    app.streams.closed("tool-stream-1").await;
    assert!(app.streams.views("default").await.is_empty());
    // An ask rule that would hold an approval for an hour still asks for every view.
    crate::authz::store(
        &app.db,
        "default",
        "version: 2\ndefault: allow\nask:\n  - { who: \"person:nathan\", can: attach, to: \"other@home\", for: 1h }\n",
    )
    .await
    .unwrap();
    app.streams.running_tool("tool-stream-2", "default", "other@home", "browser", "home").await;
    for _ in 0..2 {
        let e = open("person:nathan", r("other@home")).await.unwrap_err();
        assert!(e.message.contains("waiting for the person to approve request"), "{}", e.message);
        let id = e
            .message
            .split("request ")
            .nth(1)
            .unwrap()
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .next()
            .unwrap();
        crate::approvals::decide(&app.db, "default", id, true, None, "person:nathan").await.unwrap();
        open("person:nathan", r("other@home")).await.unwrap();
        app.streams.closed("tool-stream-2").await;
        app.streams.running_tool("tool-stream-2", "default", "other@home", "browser", "home").await;
    }
    crate::authz::store(&app.db, "default", "version: 2\ndefault: allow\nask: []\n").await.unwrap();
    // An approval is for the device that asked and the connection it was asked for (sc-10109): another of the
    // person's devices can't spend it, nor can the same device for a connection the session opened since.
    let e = open_on("dev2", "person:nathan", r("other@home")).await.unwrap_err();
    crate::approvals::decide(&app.db, "default", &request_in(&e), true, None, "person:nathan").await.unwrap();
    let e = open("person:nathan", r("other@home")).await.unwrap_err();
    assert!(e.message.contains("waiting for the person to approve"), "dev1 can't spend dev2's: {}", e.message);
    app.streams.closed("tool-stream-2").await;
    app.streams.running_tool("tool-stream-2b", "default", "other@home", "browser", "home").await;
    let e = open_on("dev2", "person:nathan", r("other@home")).await.unwrap_err();
    assert!(e.message.contains("waiting for the person to approve"), "a new connection: {}", e.message);
    // Two connections to the same browser: the newest, the one the session opened last, is the one taken over.
    for (id, at) in [("old-conn", 1_000), ("new-conn", 2_000)] {
        app.streams.running_tool(id, "default", "twice@home", "browser", "home").await;
        sqlx::query("INSERT INTO tool_connections (tenant, stream_id, tool, server_node, caller, opened_at) VALUES ('default', ?, 'browser', 'home', 'twice@home', ?)")
            .bind(id)
            .bind(at)
            .execute(&app.db)
            .await
            .unwrap();
    }
    let e = open("person:nathan", r("twice@home")).await.unwrap_err();
    crate::approvals::decide(&app.db, "default", &request_in(&e), true, None, "person:nathan").await.unwrap();
    open("person:nathan", r("twice@home")).await.unwrap();
    assert!(home.served.lock().await.iter().any(|p| p["toolStreamId"] == "new-conn"));
    // A node that's offline: refused before anything is asked.
    crate::db::enrol(&app.db, "default", "away").await.unwrap();
    crate::people::node_owner(&app.db, "default", "away", Some(&owner), "admin", "default").await.unwrap();
    app.links.tools.lock().await.insert(("default".into(), "away".into()), vec![tool("browser", true)]);
    crate::db::replace_sessions(&app.db, "default", "away", &[s("far")]).await.unwrap();
    app.streams.running_tool("away-conn", "default", "far@away", "browser", "away").await;
    let pending = || async {
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM approvals WHERE status = 'pending'")
            .fetch_one(&app.db)
            .await
            .unwrap()
    };
    let before = pending().await;
    let e = open("person:nathan", r("far@away")).await.unwrap_err();
    assert!(e.message.contains("node away is offline"), "{}", e.message);
    assert_eq!(pending().await, before, "nothing asked for a node that's offline");
    // Someone who may attach but not use the browser learns no more than that one is open (sc-10115).
    crate::authz::store(&app.db, "default", "version: 2\ndefault: allow\nask: []\ndeny:\n  - { who: person:nathan, can: use_tool, to: \"tool:browser@home\" }\n").await.unwrap();
    let e = open("person:nathan", r("twice@home")).await.unwrap_err();
    assert_eq!(e.message, "you can't take over twice@home's browser tab");
    // A session opens its browser as foo, and is renamed bar while that connection stays open; another session is
    // foo now. A view of foo is never given the first one's browser: it's found by the session's ID (sc-10111).
    crate::authz::store(&app.db, "default", "version: 2\ndefault: allow\nask: []\n").await.unwrap();
    app.streams.running_tool("foo-conn", "default", "foo@home", "browser", "home").await;
    let renamed = serde_json::json!({"sessionId": "id-foo", "meta": {"tab": "bar"}});
    let now_foo = serde_json::json!({"sessionId": "id-y", "meta": {"tab": "foo"}});
    crate::db::replace_sessions(&app.db, "default", "home", &[renamed, now_foo]).await.unwrap();
    let e = open("person:nathan", r("foo@home")).await.unwrap_err();
    assert!(e.message.contains("foo@home has no browser open"), "{}", e.message);
    let e = open("person:nathan", r("bar@home")).await.unwrap_err();
    assert!(e.message.contains("waiting for the person to approve"), "bar's own browser: {}", e.message);
    crate::approvals::decide(&app.db, "default", &request_in(&e), true, None, "person:nathan").await.unwrap();
    open("person:nathan", r("bar@home")).await.unwrap();
    assert!(home.served.lock().await.iter().any(|p| p["toolStreamId"] == "foo-conn"));
    // An ID a node gives that isn't one of its sessions now is kept, but no view ever finds it: views go by the IDs of
    // the asked node's sessions at the time.
    app.streams.running_tool("ghost-conn", "default", "ghost@home", "browser", "home").await;
    let e = open("person:nathan", r("ghost@home")).await.unwrap_err();
    assert!(e.message.contains("has no browser open"), "{}", e.message);
    let vouched = crate::browser_view::vouched_session;
    assert_eq!(vouched(Some("id-foo")).as_deref(), Some("id-foo"));
    for bad in ["", "a@home", "a\nb"] {
        assert_eq!(vouched(Some(bad)), None, "{bad:?}");
    }
}

/// Two sessions on a node go by one tab, each with a browser (sc-10111, from hosted audit's review): a view by that tab
/// is refused, never decided on one and given the other's; asked for by its ID, one is decided and approved by its ID,
/// and given its own browser.
#[tokio::test]
async fn a_tab_two_sessions_share_is_never_taken_over_by_its_name() {
    let (app, home) = fleet().await;
    let i = crate::people::NewInvite { handle: "nathan", role: "member", teams: &[], person: None };
    let code = crate::people::invite(&app.db, "default", i, "admin").await.unwrap();
    let who = crate::people::Redeemer::New { display_name: "nathan" };
    let nathan = crate::people::invite_redeem(&app.db, &code, who).await.unwrap().person;
    let owner = crate::people::Owner::Person(nathan.clone());
    crate::people::node_owner(&app.db, "default", "home", Some(&owner), "admin", "default").await.unwrap();
    crate::authz::store(&app.db, "default", "version: 2\ndefault: allow\nask: []\n").await.unwrap();
    let tool = l::ToolInfo { name: "browser".into(), browser: true, ..Default::default() };
    app.links.tools.lock().await.insert(("default".into(), "home".into()), vec![tool]);
    let twin = |id: &str| serde_json::json!({"sessionId": id, "meta": {"tab": "pair"}});
    crate::db::replace_sessions(&app.db, "default", "home", &[twin("id-pair"), twin("id-two")]).await.unwrap();
    // `running_tool` vouches for `id-<tab>`: this one is id-pair's.
    app.streams.running_tool("pair-conn", "default", "pair@home", "browser", "home").await;
    let open = |session: &str| {
        let (app, nathan) = (app.clone(), nathan.clone());
        let req = crate::browser_view::ViewRequest { session: session.into(), browser: None };
        async move {
            let on = crate::browser_view::OnDevice { id: "dev1", person_id: &nathan, label: "phone" };
            Box::pin(crate::browser_view::open(&app, "default", "person:nathan", on, &req)).await
        }
    };
    let e = open("pair@home").await.unwrap_err();
    assert!(e.message.contains("2 sessions on home are called pair: ask for one by its session ID"), "{}", e.message);
    let e = open("id-two@home").await.unwrap_err();
    assert!(e.message.contains("id-two@home has no browser open"), "the other's browser is never its: {}", e.message);
    let e = open("id-pair@home").await.unwrap_err();
    assert!(e.message.contains("waiting for the person to approve request"), "{}", e.message);
    let request = e.message.split("request ").nth(1).unwrap();
    let request = request.split(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap().to_string();
    let detail: String = sqlx::query_scalar("SELECT detail FROM approvals WHERE id = ?")
        .bind(&request)
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert!(detail.contains("id-pair@home"), "approved by its ID: {detail}");
    crate::approvals::decide(&app.db, "default", &request, true, None, "person:nathan").await.unwrap();
    open("id-pair@home").await.unwrap();
    assert!(home.served.lock().await.iter().any(|p| p["toolStreamId"] == "pair-conn"));
}
