use std::sync::Mutex as StdMutex;

use axum::routing::post as post_route;

use super::*;

async fn app() -> Arc<App> {
    Arc::new(App {
        db: crate::db::open_memory().await.unwrap(),
        links: Default::default(),
        hook_limits: Default::default(),
        admin_token_hash: Default::default(),
        streams: Default::default(),
        authz: Default::default(),
        audit: crate::audit::Audit::new(None),
    })
}

async fn join(app: &App, handle: &'static str, role: &'static str) -> String {
    let i = crate::people::NewInvite { handle, role, teams: &[], person: None };
    let code = crate::people::invite(&app.db, DEFAULT_TENANT, i, "admin").await.unwrap();
    crate::people::invite_redeem(&app.db, &code, crate::people::Redeemer::New { display_name: handle })
        .await
        .unwrap()
        .person
}

fn bearer(t: &str) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert("authorization", format!("Bearer {t}").parse().unwrap());
    h
}

fn event(kind: &str, body: Value) -> Event {
    Event {
        channel: if kind.starts_with("session.") { crate::status::CHANNEL.into() } else { "access".into() },
        kind: kind.into(),
        subject: None,
        at: jiff::Timestamp::now(),
        dedupe_key: None,
        summary: String::new(),
        body,
    }
}

/// A relay that records the pushes it's sent and answers `status`.
async fn fake_relay(status: StatusCode) -> (String, Arc<StdMutex<Vec<Value>>>) {
    let got = Arc::new(StdMutex::new(Vec::new()));
    let g = got.clone();
    let router = axum::Router::new().route(
        "/v1/push",
        post_route(move |Json(v): Json<Value>| {
            let g = g.clone();
            async move {
                g.lock().unwrap().push(v);
                (status, Json(json!({})))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    allow_for_test(&url);
    (url, got)
}

fn open(identity: &age::pq::Identity, sealed: &str) -> Value {
    let bytes = base64::engine::general_purpose::STANDARD.decode(sealed).unwrap();
    serde_json::from_slice(&age::decrypt(identity, &bytes).unwrap()).unwrap()
}

#[test]
fn a_blocked_session_says_what_it_waits_for() {
    let blocked = |prompt: Value| {
        compose(&event("session.blocked", json!({"node": "mac", "sessionId": "s1", "tab": "deploy", "prompt": prompt})))
            .unwrap()
    };
    let n = blocked(json!({"kind": "permission", "tool": {"name": "Bash", "command": "terraform apply"}}));
    assert_eq!(
        (n.kind, n.title.as_str(), n.body.as_str()),
        ("blocked", "deploy · mac", "Wants to run terraform apply")
    );
    assert_eq!(n.open, json!({"node": "mac", "sessionId": "s1"}));
    assert_eq!(
        blocked(json!({"kind": "permission", "tool": {"name": "Edit", "file": "src/a.rs"}})).body,
        "Wants to change src/a.rs"
    );
    assert_eq!(blocked(json!({"kind": "question", "questions": [{"question": "Which one?"}]})).body, "Which one?");
    assert_eq!(blocked(Value::Null).body, "Waiting for you");
    let again = blocked(json!({"kind": "plan"}));
    assert_eq!(again.collapse, n.collapse, "a session's newer prompt replaces its older one");
    assert!(!again.collapse.unwrap().contains("mac"), "the relay never sees the names");
}

#[test]
fn an_approval_uses_access_controls_own_words() {
    let e = event(
        "access.ask",
        json!({"id": "apr_1", "from": "deploy@mac", "line": "deploy@mac asks to read the prod secret",
        "detail": "the agent's own text"}),
    );
    let n = compose(&e).unwrap();
    assert_eq!((n.title.as_str(), n.body.as_str()), ("deploy@mac", "deploy@mac asks to read the prod secret"));
    assert_eq!(n.open, json!({"approval": "apr_1"}));
}

#[test]
fn the_plaintext_stays_small_and_opens_with_the_phones_key() {
    let n = Note { kind: "blocked", title: "t".into(), body: "word ".repeat(400), open: json!({}), collapse: None };
    let text = plaintext(&n, 1);
    assert!(text.len() <= MAX_PLAINTEXT, "{}", text.len());
    let id = age::pq::Identity::generate();
    let sealed = seal(&id.to_public().to_string(), &text).unwrap();
    assert!(sealed.len() <= 3600, "fits the relay's limit: {}", sealed.len());
    assert_eq!(open(&id, &sealed)["title"], "t");
    assert!(seal("age1notakey", &text).is_err());
}

#[tokio::test]
async fn a_phone_turns_push_on_and_off_with_its_own_token() {
    let app = app().await;
    let (relay, _) = fake_relay(StatusCode::ACCEPTED).await;
    let person = join(&app, "ana", "member").await;
    let (device, token) = crate::devices::add(&app.db, DEFAULT_TENANT, &person, "phone", None, "admin").await.unwrap();
    let recipient = age::pq::Identity::generate().to_public().to_string();
    let put_with = |relay: &str, handle: &str, recipient: &str| PutPush {
        relay: relay.into(),
        handle: handle.into(),
        recipient: recipient.into(),
    };

    for (p, why) in [
        (put_with("https://elsewhere.example", "ph_abc", &recipient), "relay"),
        (put_with(&relay, "not-a-handle", &recipient), "handle"),
        (put_with(&relay, "ph_abc", "age1xyz"), "recipient"),
    ] {
        let r = put(State(app.clone()), bearer(&token), Json(p)).await;
        assert_eq!(r.unwrap_err().0, StatusCode::BAD_REQUEST, "{why}");
    }
    assert!(put(State(app.clone()), bearer("fld_wrong"), Json(put_with(&relay, "ph_abc", &recipient))).await.is_err());
    assert!(!is_on(&app, DEFAULT_TENANT, &device).await);

    let _ = put(State(app.clone()), bearer(&token), Json(put_with(&format!("{relay}/"), "ph_abc", &recipient)))
        .await
        .unwrap();
    assert!(is_on(&app, DEFAULT_TENANT, &device).await);
    let me = crate::devices::get_me(State(app.clone()), bearer(&token)).await.unwrap().0;
    assert_eq!(me["push"]["on"], true);
    assert!(me["push"]["relays"].as_array().unwrap().iter().any(|r| r == &json!(relay)));

    let _ = delete(State(app.clone()), bearer(&token)).await.unwrap();
    assert!(!is_on(&app, DEFAULT_TENANT, &device).await);
}

#[tokio::test]
async fn an_approval_is_pushed_sealed_to_those_who_decide_it() {
    let app = app().await;
    let (relay, got) = fake_relay(StatusCode::ACCEPTED).await;
    let admin = join(&app, "boss", "admin").await;
    let member = join(&app, "ana", "member").await;
    let boss_key = age::pq::Identity::generate();
    for (person, handle, key) in [
        (&admin, "ph_boss", boss_key.to_public().to_string()),
        (&member, "ph_ana", age::pq::Identity::generate().to_public().to_string()),
    ] {
        let (_, token) = crate::devices::add(&app.db, DEFAULT_TENANT, person, "phone", None, "admin").await.unwrap();
        let p = PutPush { relay: relay.clone(), handle: handle.into(), recipient: key };
        let _ = put(State(app.clone()), bearer(&token), Json(p)).await.unwrap();
    }
    let e = event("access.ask", json!({"id": "apr_1", "from": "deploy@mac", "line": "deploy@mac asks to read prod"}));
    notify(&app, DEFAULT_TENANT, &e).await;

    let got = got.lock().unwrap();
    assert_eq!(got.len(), 1, "only the admin decides it: {got:?}");
    assert_eq!(got[0]["handle"], "ph_boss");
    assert!(!got[0].to_string().contains("deploy"), "the relay sees nothing readable");
    let opened = open(&boss_key, got[0]["sealed"].as_str().unwrap());
    assert_eq!(
        (opened["kind"].as_str(), opened["body"].as_str()),
        (Some("approval"), Some("deploy@mac asks to read prod"))
    );
    assert_eq!(opened["open"]["approval"], "apr_1");
}

#[tokio::test]
async fn a_handle_the_relay_forgot_turns_push_off_for_that_phone() {
    let app = app().await;
    let (relay, got) = fake_relay(StatusCode::GONE).await;
    let admin = join(&app, "boss", "admin").await;
    let (device, token) = crate::devices::add(&app.db, DEFAULT_TENANT, &admin, "phone", None, "admin").await.unwrap();
    let key = age::pq::Identity::generate().to_public().to_string();
    let _ = put(State(app.clone()), bearer(&token), Json(PutPush { relay, handle: "ph_gone".into(), recipient: key }))
        .await
        .unwrap();
    notify(&app, DEFAULT_TENANT, &event("access.ask", json!({"id": "apr_1", "line": "x"}))).await;
    assert_eq!(got.lock().unwrap().len(), 1);
    assert!(!is_on(&app, DEFAULT_TENANT, &device).await);
}

#[test]
fn only_blocked_sessions_and_approvals_are_pushed() {
    assert!(wanted(&event("session.blocked", json!({}))));
    assert!(wanted(&event("access.ask", json!({}))));
    assert!(!wanted(&event("session.idle", json!({}))));
    assert!(!wanted(&event("access.decided", json!({}))));
}

#[tokio::test]
async fn handles_are_sealed_at_rest_under_the_signers_key_and_one_it_cant_open_is_forgotten() {
    let app = app().await;
    let (relay, _) = fake_relay(StatusCode::ACCEPTED).await;
    let admin = join(&app, "boss", "admin").await;
    let mut devices = Vec::new();
    for handle in ["ph_one", "ph_two"] {
        let (device, token) =
            crate::devices::add(&app.db, DEFAULT_TENANT, &admin, "phone", None, "admin").await.unwrap();
        let recipient = age::pq::Identity::generate().to_public().to_string();
        let p = PutPush { relay: relay.clone(), handle: handle.into(), recipient };
        let _ = put(State(app.clone()), bearer(&token), Json(p)).await.unwrap();
        devices.push(device);
    }
    let stored = |device: String| {
        let app = app.clone();
        async move {
            sqlx::query_scalar::<_, String>("SELECT push_handle FROM devices WHERE id = ?")
                .bind(device)
                .fetch_one(&app.db)
                .await
                .unwrap()
        }
    };
    // Before the signer gives its key (or on a plane without one), as they came.
    assert_eq!(stored(devices[0].clone()).await, "ph_one");

    let key = fleetlayer_plane::storage::derive(&[3; 32], fleetlayer_plane::storage::PUSH_HANDLES).unwrap();
    assert_eq!(seal_stored(&app, &key).await.unwrap(), (2, 0, false));
    let one = stored(devices[0].clone()).await;
    assert!(fleetlayer_plane::storage::is_sealed(&one) && !one.contains("ph_one"), "{one}");
    assert_eq!(from_store(Some(&key), DEFAULT_TENANT, &devices[0], &one), Stored::Handle("ph_one".into()));
    assert_eq!(from_store(None, DEFAULT_TENANT, &devices[0], &one), Stored::NoKeyYet);
    assert_eq!(from_store(Some(&key), DEFAULT_TENANT, &devices[1], &one), Stored::Lost, "moved to another row");
    assert_eq!(seal_stored(&app, &key).await.unwrap(), (0, 0, false), "nothing to do twice");

    // A damaged handle beside one that opens: that one is forgotten (the phone registers again), the other kept.
    sqlx::query("UPDATE devices SET push_handle = ? WHERE id = ?")
        .bind(fleetlayer_plane::storage::seal(&key, "elsewhere", b"ph_two").unwrap())
        .bind(&devices[1])
        .execute(&app.db)
        .await
        .unwrap();
    assert_eq!(seal_stored(&app, &key).await.unwrap(), (0, 1, false));
    assert!(is_on(&app, DEFAULT_TENANT, &devices[0]).await && !is_on(&app, DEFAULT_TENANT, &devices[1]).await);
}

#[tokio::test]
async fn a_key_that_opens_none_of_the_handles_forgets_none() {
    let app = app().await;
    let (relay, _) = fake_relay(StatusCode::ACCEPTED).await;
    let admin = join(&app, "boss", "admin").await;
    let (device, token) = crate::devices::add(&app.db, DEFAULT_TENANT, &admin, "phone", None, "admin").await.unwrap();
    let recipient = age::pq::Identity::generate().to_public().to_string();
    let p = PutPush { relay: relay.clone(), handle: "ph_kept".into(), recipient };
    let _ = put(State(app.clone()), bearer(&token), Json(p)).await.unwrap();
    let key = fleetlayer_plane::storage::derive(&[5; 32], fleetlayer_plane::storage::PUSH_HANDLES).unwrap();
    assert_eq!(seal_stored(&app, &key).await.unwrap(), (1, 0, false));
    // A signer whose folder was swapped: its key opens nothing here, so nothing is forgotten.
    let wrong = fleetlayer_plane::storage::derive(&[6; 32], fleetlayer_plane::storage::PUSH_HANDLES).unwrap();
    assert_eq!(seal_stored(&app, &wrong).await.unwrap(), (0, 0, true), "the wrong key: /healthz says so");
    assert!(is_on(&app, DEFAULT_TENANT, &device).await);
    // The right key again opens it.
    let stored: String = sqlx::query_scalar("SELECT push_handle FROM devices WHERE id = ?")
        .bind(&device)
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(from_store(Some(&key), DEFAULT_TENANT, &device, &stored), Stored::Handle("ph_kept".into()));
}
