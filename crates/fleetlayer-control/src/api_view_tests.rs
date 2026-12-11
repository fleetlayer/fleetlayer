//! The view scope (sc-9994): a view-only dashboard's token reads the fleet as the person it names and the control
//! plane refuses it every change, whoever it names. And a browser takeover's approval, the person's own (sc-10109).

use super::tests::{app, bearer, body, pending};
use super::*;

/// sam (an admin) and lee (a member), by person ID.
async fn people(app: &App) -> (String, String) {
    let mut ids = vec![];
    for (handle, role) in [("sam", "admin"), ("lee", "member")] {
        let i = crate::people::NewInvite { handle, role, teams: &[], person: None };
        let code = crate::people::invite(&app.db, DEFAULT_TENANT, i, "admin").await.unwrap();
        let r = crate::people::invite_redeem(&app.db, &code, crate::people::Redeemer::New { display_name: handle });
        ids.push(r.await.unwrap().person);
    }
    (ids[0].clone(), ids[1].clone())
}

#[tokio::test]
async fn a_view_token_reads_only_as_the_person_it_names() {
    let app = app().await;
    let (sam, lee) = people(&app).await;
    let token = db::add_token(&app.db, DEFAULT_TENANT, "dashboard-view", "view").await.unwrap();
    let with = |person: &str| {
        let mut h = bearer(&token);
        h.insert(PERSON_HEADER, person.parse().unwrap());
        h
    };
    let fleet = |h: HeaderMap| get_fleet(State(app.clone()), h, Query(Default::default()));
    // Naming nobody, or someone who isn't one of the tenant's people: refused, never the token's own rights
    assert_eq!(fleet(bearer(&token)).await.unwrap_err().0, StatusCode::FORBIDDEN);
    assert_eq!(fleet(with("p_stranger")).await.unwrap_err().0, StatusCode::FORBIDDEN);
    assert_eq!(
        get_approvals(State(app.clone()), bearer(&token), Query(Default::default())).await.unwrap_err().0,
        StatusCode::FORBIDDEN
    );
    let q = || Query(EventsQuery { after: None, ..Default::default() });
    assert_eq!(get_events(State(app.clone()), bearer(&token), q()).await.unwrap_err().0, StatusCode::FORBIDDEN);
    // As a person: the fleet, events and approvals, as them
    assert!(fleet(with(&sam)).await.is_ok());
    assert!(fleet(with(&lee)).await.is_ok());
    assert!(get_events(State(app.clone()), with(&lee), q()).await.is_ok());
    assert!(matches!(reader(&app, &with(&lee)).await.unwrap(), Reader::As { who, .. } if who == "person:lee"));
    assert_eq!(reading_person(&app, &with(&lee)).await.unwrap().as_deref(), Some("person:lee"));
    pending(&app, "ap_tool", "use_tool", "tool:browser@laptop").await;
    assert!(get_approvals(State(app.clone()), with(&sam), Query(Default::default())).await.is_ok());
    assert!(!approvals_view(&app, &with(&sam), "*").await.unwrap().decides(), "an admin's view never decides");
    let Json(t) = get_token(State(app.clone()), with(&sam)).await.unwrap();
    assert_eq!(t["scope"], json!("view"));
    // It has no person to act for in a change: delegated_person is a delegate token's alone
    assert_eq!(delegated_person(&app, &with(&sam)).await.unwrap(), None);
}

#[tokio::test]
async fn a_view_token_is_refused_the_routes_that_dont_filter_to_its_person() {
    let app = app().await;
    let (sam, lee) = people(&app).await;
    let token = db::add_token(&app.db, DEFAULT_TENANT, "dashboard-view", "view").await.unwrap();
    for person in [&sam, &lee] {
        let mut h = bearer(&token);
        h.insert(PERSON_HEADER, person.parse().unwrap());
        let s = State(app.clone());
        let refused = |r: ApiResult, what: &str| assert_eq!(r.expect_err(what).0, StatusCode::FORBIDDEN, "{what}");
        refused(get_tools(s.clone(), h.clone()).await, "tools");
        refused(get_subscriptions(s.clone(), h.clone()).await, "subscriptions");
        refused(get_endpoints(s.clone(), h.clone()).await, "endpoints");
        refused(get_links(s.clone(), h.clone()).await, "links");
        refused(get_ownerless(s.clone(), h.clone()).await, "ownerless nodes");
        refused(get_handoff(s.clone(), h.clone(), axum::extract::Path("h_1".into())).await, "a handoff by ID");
    }
}

#[tokio::test]
async fn a_view_tokens_approvals_never_say_it_may_decide() {
    let app = app().await;
    let (sam, lee) = people(&app).await;
    let token = db::add_token(&app.db, DEFAULT_TENANT, "dashboard-view", "view").await.unwrap();
    // A request lee's own sensitive tool asks about: lee sees it, and through a delegate token may decide it
    pending(&app, "ap_own", "use_tool", "tool:browser@laptop").await;
    sqlx::query("UPDATE approvals SET owner = 'person:lee' WHERE id = 'ap_own'").execute(&app.db).await.unwrap();
    for person in [&sam, &lee] {
        let mut h = bearer(&token);
        h.insert(PERSON_HEADER, person.parse().unwrap());
        let Json(list) = get_approvals(State(app.clone()), h.clone(), Query(Default::default())).await.unwrap();
        let shown = list["approvals"].as_array().unwrap();
        assert_eq!(shown.len(), 1, "{person} sees it: {list}");
        assert_eq!(shown[0]["mayDecide"], false, "{list}");
        let Json(one) =
            get_approval(State(app.clone()), h.clone(), axum::extract::Path("ap_own".into())).await.unwrap();
        assert_eq!(one["mayDecide"], false, "{one}");
        // Who asks, in words beside the policy's name, in the list and the request alike (sc-11074)
        let asker = "ops on admin";
        assert_eq!((&shown[0]["askedBy"], &one["askedBy"]), (&asker.into(), &asker.into()), "{list} {one}");
        let Json(windows) = get_windows(State(app.clone()), h.clone()).await.unwrap();
        assert!(windows.to_string().find("\"mayClose\":true").is_none(), "{windows}");
        let e = post_approval(State(app.clone()), h, axum::extract::Path("ap_own".into()), body(true)).await;
        assert_eq!(e.unwrap_err().0, StatusCode::FORBIDDEN);
    }
}

#[tokio::test]
async fn a_view_token_changes_nothing_even_naming_an_admin() {
    let app = app().await;
    let (sam, _) = people(&app).await;
    let token = db::add_token(&app.db, DEFAULT_TENANT, "dashboard-view", "view").await.unwrap();
    let mut h = bearer(&token);
    h.insert(PERSON_HEADER, sam.parse().unwrap());
    let refused = |r: ApiResult, what: &str| {
        let e = r.expect_err(what);
        assert!(matches!(e.0, StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED), "{what}: {e:?}");
    };
    // Approvals and windows
    pending(&app, "ap_tool", "use_tool", "tool:browser@laptop").await;
    let path = |id: &str| axum::extract::Path(id.to_string());
    refused(post_approval(State(app.clone()), h.clone(), path("ap_tool"), body(true)).await, "deciding");
    let status: String =
        sqlx::query_scalar("SELECT status FROM approvals WHERE id = 'ap_tool'").fetch_one(&app.db).await.unwrap();
    assert_eq!(status, "pending");
    refused(delete_window(State(app.clone()), h.clone(), path("admin")).await, "closing a window");
    refused(delete_approver_key(State(app.clone()), h.clone(), path("ak_1")).await, "removing an approver key");
    // Saying, resuming and starting sessions
    let say = PostSay {
        images: vec![],
        files: vec![],
        to: "review@laptop".into(),
        text: "hi".into(),
        from: None,
        page: None,
        message_id: None,
        if_status_changed_at: None,
        sealed: None,
    };
    refused(say_posted(app.clone(), h.clone(), say).await, "saying");
    let resume = Json(PostResume { node: "laptop".into(), session_id: "s-1".into() });
    refused(post_resume(State(app.clone()), h.clone(), resume).await, "resuming");
    let stop = Json(PostInterrupt { to: "review@laptop".into(), page: None });
    refused(post_interrupt(State(app.clone()), h.clone(), stop).await, "stopping a turn");
    let now = |to: &str| Json(PostInterrupt { to: to.into(), page: None });
    refused(post_send_now(State(app.clone()), h.clone(), now("review@laptop")).await, "sending queued messages now");
    refused(post_clear_input(State(app.clone()), h.clone(), now("review@laptop")).await, "clearing the input line");
    let anyway =
        Json(crate::send_anyway::PostSendAnyway { to: "review@laptop".into(), message_id: "message-1".into() });
    refused(
        crate::send_anyway::post_send_anyway(State(app.clone()), h.clone(), anyway).await,
        "sending a held message anyway",
    );
    refused(crate::new_session::get(State(app.clone()), h.clone()).await, "starting a session");
    // People and their settings
    refused(get_people(State(app.clone()), h.clone()).await, "managing people");
    refused(crate::notifications::person(&app, &h).await.map(|_| Json(json!({}))), "notification settings");
    // No passkey session to borrow
    assert_eq!(acting_sid(&app, &h).await.unwrap(), None);
}

#[tokio::test]
async fn a_scope_this_release_doesnt_know_reads_nothing() {
    let app = app().await;
    let token = db::add_token(&app.db, DEFAULT_TENANT, "future", "view").await.unwrap();
    // As a newer release's scope would arrive after a rollback (its CHECK allows it; one connection, so the pragma holds)
    sqlx::query("PRAGMA ignore_check_constraints = ON").execute(&app.db).await.unwrap();
    sqlx::query("UPDATE api_tokens SET scope = 'someday' WHERE name = 'future'").execute(&app.db).await.unwrap();
    assert_eq!(db::token_scope(&app.db, &token).await.unwrap().map(|(_, s)| s).as_deref(), Some("someday"));
    assert_eq!(scope_of(&app, &bearer(&token)).await, None);
    let e = get_fleet(State(app.clone()), bearer(&token), Query(Default::default())).await.unwrap_err();
    assert_eq!(e.0, StatusCode::UNAUTHORIZED);
}

/// A browser takeover (sc-10109) is approved only by the person it's for, once they've confirmed it with their passkey:
/// one of the tenant's admins may refuse it, never approve it for them. Approved, it waits minutes to be used, not an
/// hour.
#[tokio::test]
async fn only_its_own_person_approves_a_browser_takeover() {
    let app = app().await;
    let (sam, lee) = people(&app).await;
    let token = db::add_token(&app.db, DEFAULT_TENANT, "dashboard", "delegate").await.unwrap();
    let with = |person: &str| {
        let mut h = bearer(&token);
        h.insert(PERSON_HEADER, person.parse().unwrap());
        h
    };
    let path = |id: &str| axum::extract::Path(id.to_string());
    pending(&app, "ap_view", "attach", "review@home#browser-view:browser@home:dev1:0123456789abcdef").await;
    sqlx::query("UPDATE approvals SET strong = 1, owner = 'person:lee', subject = 'person:lee', hold_ms = 0 WHERE id = 'ap_view'")
        .execute(&app.db)
        .await
        .unwrap();
    let e = post_approval(State(app.clone()), with(&sam), path("ap_view"), body(true)).await.unwrap_err();
    assert!(e.0 == StatusCode::FORBIDDEN && e.1.contains("only the person taking it over"), "{}", e.1);
    crate::stepup::record(&app.db, DEFAULT_TENANT, "ap_view", &lee, "signin", 3_600_000).await.unwrap();
    let _ = post_approval(State(app.clone()), with(&lee), path("ap_view"), body(true)).await.unwrap();
    let (status, expires): (String, i64) =
        sqlx::query_as("SELECT status, expires_at FROM approvals WHERE id = 'ap_view'")
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(status, "approved");
    assert!(expires <= db::now_ms() + crate::browser_view::APPROVAL_WAITS_MS, "{expires}");
    // An admin's approve token: their own takeover is theirs to approve, someone else's only to refuse.
    let deck = db::add_scoped_token(&app.db, DEFAULT_TENANT, "deck", "approve", Some(&sam), None).await.unwrap();
    for (id, owner) in [("ap_mine", "person:sam"), ("ap_lees", "person:lee")] {
        pending(&app, id, "attach", "review@home#browser-view:browser@home:dev1:0123456789abcdef").await;
        sqlx::query("UPDATE approvals SET strong = 1, owner = ?, subject = ?, hold_ms = 0 WHERE id = ?")
            .bind(owner)
            .bind(owner)
            .bind(id)
            .execute(&app.db)
            .await
            .unwrap();
        crate::stepup::record(&app.db, DEFAULT_TENANT, id, &sam, "signin", 3_600_000).await.unwrap();
    }
    let _ = post_approval(State(app.clone()), bearer(&deck), path("ap_mine"), body(true)).await.unwrap();
    let e = post_approval(State(app.clone()), bearer(&deck), path("ap_lees"), body(true)).await.unwrap_err();
    assert!(e.0 == StatusCode::FORBIDDEN && e.1.contains("only the person taking it over"), "{}", e.1);
    let _ = post_approval(State(app.clone()), bearer(&deck), path("ap_lees"), body(false)).await.unwrap();
}

/// A session row with `meta` as given, on the laptop.
async fn session_with(app: &App, id: &str, meta: Value) {
    let data = json!({"sessionId": id, "meta": meta});
    sqlx::query(
        "INSERT INTO sessions (tenant, node, session_id, data, updated_at) VALUES ('default', 'laptop', ?, ?, 0)
         ON CONFLICT (tenant, node, session_id) DO UPDATE SET data = excluded.data",
    )
    .bind(id)
    .bind(data.to_string())
    .execute(&app.db)
    .await
    .unwrap();
}

#[tokio::test]
async fn the_dashboard_waits_on_the_questions_view_as_its_person() {
    let app = app().await;
    let (sam, _lee) = people(&app).await;
    crate::authz::store(&app.db, DEFAULT_TENANT, "version: 2\ndefault: allow\n").await.unwrap();
    sqlx::query(
        "INSERT INTO nodes (tenant, name, token_hash, created_at, owner) VALUES ('default', 'laptop', 'h', 0, ?)",
    )
    .bind(&sam)
    .execute(&app.db)
    .await
    .unwrap();
    let token = db::add_token(&app.db, DEFAULT_TENANT, "dashboard-view", "view").await.unwrap();
    let mut h = bearer(&token);
    h.insert(PERSON_HEADER, sam.parse().unwrap());
    session_with(&app, "s1", json!({"tab": "api", "status": "working"})).await;
    let fleet = |unless: Option<String>, wait: u64| {
        let (app, h) = (app.clone(), h.clone());
        async move {
            let q = FleetQuery { unless, wait: Some(wait), forms: Some(true), ..Default::default() };
            get_fleet(State(app), h, Query(q)).await.unwrap().0
        }
    };
    let first = fleet(None, 0).await;
    assert_eq!(first["sessions"], json!([]), "nothing waits on anyone");
    let etag = first["etag"].as_str().unwrap().to_string();
    // A session's work changing isn't a question: the wait runs out with the same view.
    let waiting = tokio::spawn(fleet(Some(etag.clone()), 1));
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    session_with(&app, "s1", json!({"tab": "api", "status": "idle"})).await;
    app.links.fleet_touched();
    assert_eq!(waiting.await.unwrap()["etag"], etag.as_str());
    // A question asked while it waits: the answer comes then, with the question.
    let started = std::time::Instant::now();
    let waiting = tokio::spawn(fleet(Some(etag.clone()), 30));
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    session_with(&app, "s1", json!({"tab": "api", "status": "idle", "forms": [{"id": "q_1"}]})).await;
    app.links.fleet_touched();
    let next = waiting.await.unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(10), "answered when it changed");
    assert_ne!(next["etag"], etag.as_str());
    assert_eq!(next["sessions"][0]["meta"]["forms"][0]["id"], "q_1");
    assert!(next["sessions"][0]["meta"].get("status").is_none(), "nothing that changes with its work");
}

#[tokio::test]
async fn a_nodes_questions_view_names_each_node_it_may_read() {
    // `fleetlayer ask pending` reads this view through its node: without the nodes, a node with no questions looked
    // like one that had gone (sc-11938's list was empty there).
    let app = app().await;
    crate::authz::store(&app.db, DEFAULT_TENANT, "version: 2\ndefault: allow\n").await.unwrap();
    for name in ["laptop", "box"] {
        sqlx::query("INSERT INTO nodes (tenant, name, token_hash, created_at) VALUES ('default', ?, ?, 0)")
            .bind(name)
            .bind(format!("h-{name}"))
            .execute(&app.db)
            .await
            .unwrap();
    }
    session_with(&app, "s1", json!({"tab": "api", "status": "idle", "forms": [{"id": "q_1"}]})).await;
    let v = crate::fleet_view::for_node(&app, DEFAULT_TENANT, "laptop", json!({"forms": true})).await.unwrap();
    // The same nodes as its full view (one it may read nothing of isn't named), each only by name and whether linked.
    let full = crate::fleet_view::for_node(&app, DEFAULT_TENANT, "laptop", json!({})).await.unwrap();
    let names = |v: &Value| v["nodes"].as_array().unwrap().iter().map(|n| n["name"].clone()).collect::<Vec<_>>();
    assert_eq!(names(&v), names(&full));
    assert!(names(&v).contains(&json!("laptop")));
    assert!(v["nodes"].as_array().unwrap().iter().all(|n| n.as_object().unwrap().len() == 2 && n["online"] == false));
    assert_eq!(v["sessions"][0]["meta"]["forms"][0]["id"], "q_1");
    assert!(v.get("adminDevices").is_none(), "only what the questions view needs");
}
