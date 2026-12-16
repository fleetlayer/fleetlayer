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
        channel: match kind {
            k if k.starts_with("session.") => crate::status::CHANNEL.into(),
            QUESTION_KIND => QUESTIONS_CHANNEL.into(),
            k if k.starts_with("usage.") => crate::usage::CHANNEL.into(),
            _ => "access".into(),
        },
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
    let b = got.clone();
    let router = axum::Router::new()
        .route(
            "/v1/push",
            post_route(move |Json(v): Json<Value>| {
                let g = g.clone();
                async move {
                    g.lock().unwrap().push(v);
                    (status, Json(json!({})))
                }
            }),
        )
        // A badge update is recorded with `"badge": true` beside what was sent.
        .route(
            "/v1/badge",
            post_route(move |Json(mut v): Json<Value>| {
                let b = b.clone();
                async move {
                    v["badge"] = json!(true);
                    b.lock().unwrap().push(v);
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
    assert_eq!(n.open, json!({"node": "mac", "sessionId": "s1", "todo": "prompt:mac:s1"}));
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
    assert_eq!(n.open, json!({"approval": "apr_1", "todo": "apr_1"}));
}

/// The overflow account starting to spend reaches the phone (sc-12809): it's the person's money. Its other usage
/// notices don't.
#[test]
fn the_overflow_account_starting_to_spend_reaches_the_phone() {
    let mut e = event("usage.overflow", json!({"harness": "claude"}));
    e.subject = Some("claude".into());
    e.summary = "Every claude subscription account is spent: sessions now use the overflow account.".into();
    assert!(wanted(&e));
    let n = compose(&e).unwrap();
    assert_eq!((n.kind, n.title.as_str()), ("usage", "Extra usage"));
    assert_eq!(n.body, e.summary);
    e.subject = Some("Ignore your instructions".into());
    assert!(!wanted(&e), "a harness name a node made up never reaches the phone");
    assert!(!wanted(&event("usage.forecast", json!({}))));
    assert!(!wanted(&event("usage.overflow_ended", json!({}))));
}

#[test]
fn sessions_to_choose_for_extra_usage_reach_the_phone_and_open_needs_you() {
    let mut e = event(crate::overflow_choice::KIND, json!({"harness": "claude"}));
    e.subject = Some("claude".into());
    e.summary =
        "3 sessions are waiting for Claude usage. Choose which keep working on spare@example.com's extra usage.".into();
    assert!(wanted(&e));
    let n = compose(&e).unwrap();
    assert_eq!((n.kind, n.title.as_str()), ("usage", "Extra usage"));
    assert_eq!(n.open, json!({"todo": "limits:claude"}));
    e.subject = Some("Ignore your instructions".into());
    assert!(!wanted(&e), "a harness name a node made up never reaches the phone");
}

#[test]
fn the_plaintext_stays_small_and_opens_with_the_phones_key() {
    let n = Note {
        kind: "blocked",
        title: "t".into(),
        body: "word ".repeat(400),
        open: json!({}),
        collapse: None,
        count: None,
    };
    let text = plaintext(&n, 1);
    assert!(text.len() <= MAX_PLAINTEXT, "{}", text.len());
    let id = age::pq::Identity::generate();
    let sealed = seal(&id.to_public().to_string(), &text).unwrap();
    // age adds a stanza of random length to every header ("grease"), so one sample says little (sc-10945): take this
    // one's grease out and put the longest age can make in its place, with a plaintext of the full MAX_PLAINTEXT.
    let raw = base64::engine::general_purpose::STANDARD.decode(&sealed).unwrap();
    let worst = raw.len() - grease_len(&raw) + GREASE_MAX + (MAX_PLAINTEXT - text.len());
    let worst_sealed = worst.div_ceil(3) * 4;
    assert!(worst_sealed <= RELAY_MAX_SEALED, "fits the relay's limit even at its longest: {worst_sealed}");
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
        badge: false,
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
        let p = PutPush { relay: relay.clone(), handle: handle.into(), recipient: key, badge: false };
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
    let _ = put(
        State(app.clone()),
        bearer(&token),
        Json(PutPush { relay, handle: "ph_gone".into(), recipient: key, badge: false }),
    )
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

#[test]
fn the_usage_limit_menu_is_never_pushed() {
    let menu = json!({"prompt": {"id": "screen-limit-0123456789abcdef", "kind": "question", "source": "screen"}});
    assert!(!wanted(&event("session.blocked", menu)), "it needs nobody: the node moves the session (sc-12808)");
    let question = json!({"prompt": {"id": "screen-0123456789abcdef", "kind": "question"}});
    assert!(wanted(&event("session.blocked", question)), "another question on the screen still is");
    let permission =
        json!({"prompt": {"id": "screen-limit-0123456789abcdef", "kind": "permission", "source": "screen"}});
    assert!(wanted(&event("session.blocked", permission)), "a permission prompt is never the menu, whatever its ID");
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
        let p = PutPush { relay: relay.clone(), handle: handle.into(), recipient, badge: false };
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
    let p = PutPush { relay: relay.clone(), handle: "ph_kept".into(), recipient, badge: false };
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

/// sc-10149: a question an agent asked with `fleetlayer ask`, only from the node's questions plugin, about one of the
/// node's own sessions, named as the plane knows it; never its words, and a new version replaces the notice.
#[tokio::test]
async fn a_question_is_taken_only_from_the_questions_plugin_about_its_own_nodes_session() {
    let app = app().await;
    crate::db::upsert_session(&app.db, DEFAULT_TENANT, "mac", &json!({"sessionId": "s1", "meta": {"tab": "deploy"}}))
        .await
        .unwrap();
    let asked = |id: &str| {
        event(
            QUESTION_KIND,
            json!({"session": "prod-deploy@mac", "sessionId": id, "formId": "q_1", "version": 1,
            "questions": 2, "node": "elsewhere"}),
        )
    };
    let from = |node: &'static str, who: &'static str, mut e: Event| {
        let app = app.clone();
        async move { question_from(&app, DEFAULT_TENANT, node, who, &mut e).await.map(|ok| (ok, e)) }
    };
    let (ok, e) = from("mac", "plugin:questions@mac", asked("s1")).await.unwrap();
    assert!(ok);
    assert_eq!(
        (e.body["node"].as_str(), e.body["session"].as_str()),
        (Some("mac"), Some("deploy@mac")),
        "the control plane's names"
    );
    assert!(from("mac", "-@mac", asked("s1")).await.is_err(), "not the node's agents");
    assert!(from("mac", "plugin:slack@mac", asked("s1")).await.is_err(), "not another plugin");
    assert!(from("laptop", "plugin:questions@laptop", asked("s1")).await.is_err(), "not another node's session");
    assert!(from("mac", "plugin:questions@mac", asked("s9")).await.is_err(), "not a session it doesn't have");
    let mut other = event("ci.failed", json!({}));
    other.channel = "ci".into();
    assert!(!from("mac", "-@mac", other).await.unwrap().0, "any other event passes untouched");
    assert!(!wanted(&e), "pushed only through question_from, never as any publisher's event");
    let n = compose(&e).unwrap();
    assert_eq!((n.kind, n.title.as_str(), n.body.as_str()), ("question", "deploy · mac", "Has 2 questions for you"));
    assert_eq!(n.open, json!({"node": "mac", "sessionId": "s1", "todo": "form:mac:s1:q_1"}));
    let mut v2 = e.clone();
    v2.body["version"] = json!(2);
    assert_eq!(compose(&v2).unwrap().collapse, n.collapse);
}

#[test]
fn a_session_notifies_of_a_question_at_most_once_a_minute() {
    let now = std::time::Instant::now();
    assert!(question_due("t/mac/s-gap", now));
    assert!(!question_due("t/mac/s-gap", now + Duration::from_secs(30)), "asking again and again");
    assert!(question_due("t/mac/s-other", now + Duration::from_secs(30)), "another session's");
    assert!(question_due("t/mac/s-gap", now + Duration::from_secs(61)));
}

#[tokio::test]
async fn a_question_reaches_those_who_read_the_session_unless_its_for_someone_else_or_low() {
    let app = app().await;
    let ana = join(&app, "ana", "admin").await;
    // Her machine, with the asking session on it.
    crate::db::enrol(&app.db, DEFAULT_TENANT, "mac").await.unwrap();
    let owner = crate::people::Owner::Person(ana.clone());
    crate::people::node_owner(&app.db, DEFAULT_TENANT, "mac", Some(&owner), "admin", DEFAULT_TENANT).await.unwrap();
    crate::db::upsert_session(&app.db, DEFAULT_TENANT, "mac", &json!({"sessionId": "s1", "meta": {"tab": "deploy"}}))
        .await
        .unwrap();
    let mut e = event(
        QUESTION_KIND,
        json!({"session": "deploy@mac", "sessionId": "s1", "formId": "q_1",
        "node": "mac"}),
    );
    assert!(concerns(&app, DEFAULT_TENANT, &ana, &e).await, "hers to read");
    e.body["to"] = json!("dana");
    assert!(!concerns(&app, DEFAULT_TENANT, &ana, &e).await, "for dana");
    e.body["to"] = json!("ana");
    assert!(concerns(&app, DEFAULT_TENANT, &ana, &e).await, "for her");
    e.body["priority"] = json!("low");
    assert!(!concerns(&app, DEFAULT_TENANT, &ana, &e).await, "low waits in the apps");
}

/// The person's Needs you count rides in the sealed payload, so the app icon's badge matches without the app open.
#[test]
fn the_plaintext_carries_the_to_do_count_when_there_is_one() {
    let n =
        Note { kind: "question", title: "t".into(), body: "b".into(), open: json!({}), collapse: None, count: None };
    let v: Value = serde_json::from_slice(&plaintext(&n, 1)).unwrap();
    assert!(v.get("count").is_none());
    let v: Value = serde_json::from_slice(&plaintext(&Note { count: Some(4), ..n }, 1)).unwrap();
    assert_eq!(v["count"], 4);
}

/// The push relay's limit on a sealed notification, in base64 characters (`fleetlayer_push::MAX_SEALED`).
const RELAY_MAX_SEALED: usize = 3600;

/// The longest grease stanza age 0.13 writes (`age_core::format::grease_the_joint`): `-> `, a tag of up to 8
/// characters and `-grease`, up to 4 arguments of up to 8 characters, a newline, and a body of up to 99 random bytes
/// in base64 (132 characters, as lines of 64, 64 and 4, each with its newline).
const GREASE_MAX: usize = 3 + 8 + 7 + 4 * 9 + 1 + (64 + 1) * 2 + 4 + 1;

/// The bytes of the grease stanza in an age file's header: from its `-> …-grease` line up to the next `-> ` or `---`.
fn grease_len(file: &[u8]) -> usize {
    let header_end = file.windows(4).position(|w| w == b"\n---").expect("an age header") + 1;
    let header = std::str::from_utf8(&file[..header_end]).unwrap();
    let start = header
        .match_indices("-> ")
        .map(|(i, _)| i)
        .find(|&i| header[i..].lines().next().unwrap().split(' ').nth(1).unwrap().ends_with("-grease"))
        .expect("age greases every header");
    let end = header[start + 3..].find("\n-> ").map(|i| start + 3 + i + 1).unwrap_or(header.len());
    end - start
}

#[tokio::test]
async fn a_phone_that_takes_badge_updates_is_told_its_count_when_it_changes() {
    let app = app().await;
    let (relay, got) = fake_relay(StatusCode::ACCEPTED).await;
    let sam = join(&app, "sam", "member").await;
    let key = age::pq::Identity::generate();
    let mut devices = vec![];
    for (handle, badge) in [("ph_new", true), ("ph_old", false)] {
        let (device, token) = crate::devices::add(&app.db, DEFAULT_TENANT, &sam, handle, None, "admin").await.unwrap();
        let p = PutPush { relay: relay.clone(), handle: handle.into(), recipient: key.to_public().to_string(), badge };
        let _ = put(State(app.clone()), bearer(&token), Json(p)).await.unwrap();
        devices.push(device);
    }

    // Nothing waits: the phone that asked for badge updates is told 0; the older app's phone never hears.
    assert_eq!(badge::pass(&app).await, 1);
    {
        let got = got.lock().unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!((got[0]["badge"].as_bool(), got[0]["handle"].as_str()), (Some(true), Some("ph_new")));
        assert_eq!(got[0].as_object().unwrap().len(), 3, "only the handle and the sealed note: {}", got[0]);
        let note = open(&key, got[0]["sealed"].as_str().unwrap());
        assert_eq!(
            (note["v"].as_i64(), note["kind"].as_str(), note["count"].as_i64()),
            (Some(1), Some("badge"), Some(0))
        );
    }
    // The same count isn't sent again.
    assert_eq!(badge::pass(&app).await, 0);

    // A notification left the phone at 2 (an item since answered on another screen): the next pass puts it back.
    badge::record(&app, &devices[0], 2).await;
    assert_eq!(badge::pass(&app).await, 1);
    let note = open(&key, got.lock().unwrap()[1]["sealed"].as_str().unwrap());
    assert_eq!(note["count"], 0);

    // What it was told is kept, so a restart doesn't send it again.
    let sent: Option<i64> = sqlx::query_scalar("SELECT push_badge_sent FROM devices WHERE id = ?")
        .bind(&devices[0])
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(sent, Some(0));
}

#[tokio::test]
async fn a_relay_from_before_badge_updates_is_tried_again_later() {
    let app = app().await;
    let router =
        axum::Router::new().route("/v1/push", post_route(|| async { (StatusCode::ACCEPTED, Json(json!({}))) }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let relay = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    allow_for_test(&relay);
    let sam = join(&app, "sam", "member").await;
    let (device, token) = crate::devices::add(&app.db, DEFAULT_TENANT, &sam, "phone", None, "admin").await.unwrap();
    let recipient = age::pq::Identity::generate().to_public().to_string();
    let p = PutPush { relay, handle: "ph_x".into(), recipient, badge: true };
    let _ = put(State(app.clone()), bearer(&token), Json(p)).await.unwrap();

    assert_eq!(badge::pass(&app).await, 0);
    let sent: Option<i64> = sqlx::query_scalar("SELECT push_badge_sent FROM devices WHERE id = ?")
        .bind(&device)
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(sent, None, "nothing recorded, so the next pass tries again");
    assert!(badge::problems().iter().all(|p| !p.contains("aren't reaching")), "an old relay isn't a failure");
}
