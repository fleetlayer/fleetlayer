//! A node's owner at the sign-in service (sc-10322): proposed by the control plane, recorded only as the confirming
//! admin saw it, and served only to signed requests from nodes of the same tenant.

use super::*;
use fleetlayer_secrets::workload as wl;

pub(super) fn signed_form(k: &wl::NodeKey, purpose: &str, node: &str, aud: &str, nonce: &str) -> String {
    let (r, s) = k.sign(&wl::Request {
        purpose: purpose.into(),
        node: node.into(),
        kid: k.fingerprint(),
        aud: aud.into(),
        iat: jiff::Timestamp::now().as_second(),
        nonce: nonce.into(),
        public_key: (purpose == "enrol").then(|| k.public()),
        approval: None,
    });
    format!("request={r}&signature={s}")
}

pub(super) async fn post_form(app: &Arc<web::App>, uri: &str, body: String) -> Resp {
    call(app, "POST", uri, None, Some(Body::from(body)), "application/x-www-form-urlencoded").await
}

pub(super) fn cookie(value: String) -> String {
    format!("{}={value}", if ORIGIN.starts_with("https") { "__Host-fleetlayer-signin" } else { "fleetlayer-signin" })
}

/// The confirm page shows the owner the control plane proposes, and the confirmation records that owner only if it's
/// still the one shown: never the confirming admin (an admin sets up other people's machines). Confirming again
/// (a handover) records the new owner, later, with its audit event.
#[tokio::test]
async fn an_admin_confirms_a_nodes_owner_with_its_key_and_only_the_one_shown() {
    let dir = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Seen { owner: Some("person:two".into()), ..Seen::default() }));
    let control = control_plane(seen.clone()).await;
    let mut app = app(dir.path(), &control);
    Arc::get_mut(&mut app).unwrap().workload = Some(crate::workload::Workload::open(dir.path(), vec![]).unwrap());
    let key = wl::NodeKey::load_or_create(&dir.path().join("node-sign-key")).unwrap();
    let enrol = || async {
        let r = post_form(&app, "/workload/enrol", signed_form(&key, "enrol", "agents", "", &wl::nonce())).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text);
        r.body["confirmUrl"].as_str().unwrap().split("code=").nth(1).unwrap().to_string()
    };
    let confirm = |code: String, owner: &str, cookie: String| {
        let (app, body) = (app.clone(), json!({"code": code, "tenant": "t_acme", "owner": owner}).to_string());
        async move {
            call(&app, "POST", "/workload/confirm", Some(&cookie), Some(Body::from(body)), "application/json").await
        }
    };
    let code = enrol().await;
    let mut passkey = SoftPasskey::new(true);
    let session = register(&app, &mut passkey).await;
    // Listed as an admin after the passkey exists (a passkey added once someone is listed is held for approval).
    crate::admins::add(dir.path(), "t_acme", "p_a", "operator").unwrap();
    let page = call(&app, "GET", &format!("/workload/confirm?code={code}"), Some(&session), None, "").await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    assert!(page.text.contains("Its owner") && page.text.contains("two (p_two)"), "{}", page.text);
    assert!(page.text.contains("data-owner=\"p_two\""), "{}", page.text);
    // Another owner than the page showed (none here): refused, nothing pinned.
    let r = confirm(code.clone(), "", session.clone()).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.text);
    let w = app.workload.as_ref().unwrap();
    assert!(w.pinned().await.is_empty());
    // The handle isn't what's recorded: a person by ID only.
    let r = confirm(code.clone(), "person:two", session.clone()).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.text);
    let r = confirm(code, "p_two", session).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let pin = w.pinned().await.pop().unwrap();
    assert_eq!(
        (pin.owner.as_deref(), pin.confirmed_by.as_str()),
        (Some("p_two"), "p_a"),
        "the owner, by ID, not the admin"
    );
    let first = pin.owner_at;
    assert!(first > 0);
    // A handover: the control plane proposes the team; an admin confirms again, and it's recorded later.
    // Nothing changed: trusted already, nothing to confirm.
    let r = post_form(&app, "/workload/enrol", signed_form(&key, "enrol", "agents", "", &wl::nonce())).await;
    assert_eq!(r.body["pinned"], true, "{}", r.text);
    seen.lock().unwrap().owner = Some("team:ops".into());
    let code = enrol().await;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let fresh = cookie(passkey_session(&app, "p_a", None).await);
    let page = call(&app, "GET", &format!("/workload/confirm?code={code}"), Some(&fresh), None, "").await;
    assert!(page.text.contains("the team ops"), "{}", page.text);
    assert!(page.text.contains("handed over from") && page.text.contains("p_two"), "{}", page.text);
    let r = confirm(code, "team:ops", fresh).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let pin = w.pinned().await.pop().unwrap();
    assert_eq!(pin.owner.as_deref(), Some("team:ops"));
    assert!(pin.owner_at > first, "a later word");
    let events = seen.lock().unwrap().events.clone();
    assert_eq!(events.iter().filter(|e| e.starts_with("workload_key_confirmed")).count(), 2, "{events:?}");
    // A key pinned before owners were recorded (owner_at 0) is confirmed again even when nobody owns it now, so it
    // gets an owner on record; trusted as is once it has one.
    let old = wl::NodeKey::load_or_create(&dir.path().join("old-key")).unwrap();
    let legacy =
        crate::workload::Pinned { owner: None, owner_at: 0, node: "old".into(), public_key: old.public(), ..pin };
    w.pin_for_test(&old.fingerprint(), legacy).await;
    seen.lock().unwrap().owner = Some(String::new());
    let r = post_form(&app, "/workload/enrol", signed_form(&old, "enrol", "old", "", &wl::nonce())).await;
    assert!(r.body["confirmUrl"].is_string() && r.body["ownerChange"] == true, "{}", r.text);
}

/// `POST /workload/owner` answers a node's owner only to a fresh signed request from a node pinned in the same
/// tenant, once per nonce; the unsigned GET of the binding never names it.
#[tokio::test]
async fn a_nodes_owner_is_told_only_to_signed_requests_from_its_tenant() {
    let dir = tempfile::tempdir().unwrap();
    let control = control_plane(Arc::new(Mutex::new(Seen::default()))).await;
    let mut app = app(dir.path(), &control);
    Arc::get_mut(&mut app).unwrap().workload = Some(crate::workload::Workload::open(dir.path(), vec![]).unwrap());
    let w = app.workload.as_ref().unwrap();
    let pin = |k: &wl::NodeKey, node: &str, tenant: &str, owner: Option<&str>| crate::workload::Pinned {
        node: node.into(),
        public_key: k.public(),
        tenant: tenant.into(),
        confirmed_by: "p_a".into(),
        confirmed_at: 1,
        enrolment: "e1".into(),
        owner: owner.map(str::to_string),
        owner_at: 7,
    };
    let asker = wl::NodeKey::load_or_create(&dir.path().join("asker")).unwrap();
    let laptop = wl::NodeKey::load_or_create(&dir.path().join("laptop")).unwrap();
    let outsider = wl::NodeKey::load_or_create(&dir.path().join("outsider")).unwrap();
    let stranger = wl::NodeKey::load_or_create(&dir.path().join("stranger")).unwrap();
    w.pin_for_test(&asker.fingerprint(), pin(&asker, "agents", "t_acme", None)).await;
    w.pin_for_test(&laptop.fingerprint(), pin(&laptop, "laptop", "t_acme", Some("p_two"))).await;
    w.pin_for_test(&outsider.fingerprint(), pin(&outsider, "elsewhere", "t_home", None)).await;
    let nonce = wl::nonce();
    let r = post_form(&app, "/workload/owner", signed_form(&asker, "owner", "agents", "laptop", &nonce)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(
        (r.body["owner"].as_str(), r.body["ownerAt"].as_i64(), &r.body["pinned"]),
        (Some("p_two"), Some(7), &json!(true))
    );
    assert_eq!(r.body["kid"].as_str(), Some(laptop.fingerprint().as_str()), "the key it answers for");
    // Asked about itself, a node reads its own key's pin, never another key pinned under its name.
    let again = wl::NodeKey::load_or_create(&dir.path().join("again")).unwrap();
    w.pin_for_test(
        &again.fingerprint(),
        crate::workload::Pinned { owner_at: 9, ..pin(&again, "agents", "t_acme", Some("p_new")) },
    )
    .await;
    let r = post_form(&app, "/workload/owner", signed_form(&asker, "owner", "agents", "agents", &wl::nonce())).await;
    assert_eq!(
        (r.body["kid"].as_str(), &r.body["owner"]),
        (Some(asker.fingerprint().as_str()), &Value::Null),
        "{}",
        r.text
    );
    // The same request again: a replay.
    let r = post_form(&app, "/workload/owner", signed_form(&asker, "owner", "agents", "laptop", &nonce)).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.text);
    // A node of another tenant learns nothing of this one's.
    let r =
        post_form(&app, "/workload/owner", signed_form(&outsider, "owner", "elsewhere", "laptop", &wl::nonce())).await;
    assert_eq!(
        (r.status, &r.body["pinned"], &r.body["owner"]),
        (StatusCode::OK, &json!(false), &Value::Null),
        "{}",
        r.text
    );
    // A key pinned nowhere, a signature by another key, another purpose, no node named: refused.
    let r = post_form(&app, "/workload/owner", signed_form(&stranger, "owner", "agents", "laptop", &wl::nonce())).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.text);
    let forged = signed_form(&asker, "owner", "agents", "laptop", &wl::nonce());
    let other_sig = signed_form(&stranger, "owner", "agents", "laptop", &wl::nonce());
    let forged = format!("{}&{}", forged.split('&').next().unwrap(), other_sig.split('&').nth(1).unwrap());
    let r = post_form(&app, "/workload/owner", forged).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.text);
    let r = post_form(&app, "/workload/owner", signed_form(&asker, "whoami", "agents", "laptop", &wl::nonce())).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text);
    let r = post_form(&app, "/workload/owner", signed_form(&asker, "owner", "agents", "", &wl::nonce())).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text);
    let r = post_form(&app, "/workload/owner", String::new()).await;
    assert!(r.status.is_client_error(), "unsigned: {}", r.status);
    // The binding everyone may fetch never names an owner.
    let r = call(&app, "GET", "/workload/node_keys/t_acme/laptop", None, None, "").await;
    assert!(!r.text.contains("p_two"), "{}", r.text);
}

/// Keys confirmed before owners were recorded get theirs in one go (sc-10377): the page lists each with the owner the
/// control plane names now, and one passkey sign-in records exactly those owners; a key enrolled again since, an owner
/// that changed since the page loaded, and a key that has one already are left alone.
#[tokio::test]
async fn an_admin_records_the_owners_of_older_keys_in_one_go() {
    let dir = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let mut app = app(dir.path(), &control);
    Arc::get_mut(&mut app).unwrap().workload = Some(crate::workload::Workload::open(dir.path(), vec![]).unwrap());
    let w = app.workload.as_ref().unwrap();
    let legacy = |node: &str, enrolment: &str, k: &wl::NodeKey| crate::workload::Pinned {
        node: node.into(),
        public_key: k.public(),
        tenant: "t_acme".into(),
        confirmed_by: "p_a".into(),
        confirmed_at: 1,
        enrolment: enrolment.into(),
        owner: None,
        owner_at: 0,
    };
    let keys: Vec<wl::NodeKey> =
        (0..3).map(|i| wl::NodeKey::load_or_create(&dir.path().join(format!("k{i}"))).unwrap()).collect();
    w.pin_for_test(&keys[0].fingerprint(), legacy("agents", "e1", &keys[0])).await;
    w.pin_for_test(&keys[1].fingerprint(), legacy("agents-desk", "e1", &keys[1])).await;
    // Enrolled again at the control plane since: only the single confirm records it.
    w.pin_for_test(&keys[2].fingerprint(), legacy("agents-old", "e0", &keys[2])).await;
    // Not signed in with a passkey: nothing.
    let r = call(
        &app,
        "POST",
        "/workload/owners",
        None,
        Some(Body::from(r#"{"tenant":"t_acme","nodes":[]}"#)),
        "application/json",
    )
    .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.text);
    let mut passkey = SoftPasskey::new(true);
    let session = register(&app, &mut passkey).await;
    crate::admins::add(dir.path(), "t_acme", "p_a", "operator").unwrap();
    let page = call(&app, "GET", "/workload/owners", Some(&session), None, "").await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    // Recording them all ends on a done pane (DESIGN.md, "A finished task ends on a done pane").
    assert!(page.text.contains("mark is-ok") && page.text.contains("Owners recorded"), "{}", page.text);
    assert!(
        page.text.contains("agents") && page.text.contains("agents-desk") && page.text.contains("nathan (p_nathan)"),
        "{}",
        page.text
    );
    assert!(
        page.text.contains("(2 listed)") && page.text.matches("type=\"checkbox\" checked").count() == 2,
        "{}",
        page.text
    );
    assert!(page.text.contains("enrolled again since"), "{}", page.text);
    // "Recorded 6." is good news, so it shows as a success (green), never in the red the slot used to default to
    // (Nathan, 7 Dec). A batch with machines left out is a warning, a failure an error; the slot has no look of its own.
    assert!(page.text.contains(fleetlayer_web::MESSAGE_SLOT), "{}", page.text);
    assert!(page.text.contains("showMessage(j.skipped.length ? 'warning' : 'success', 'Recorded '"), "{}", page.text);
    assert!(page.text.contains("showMessage('error', j.error"), "{}", page.text);
    fleetlayer_web::check_page(&page.text, None).unwrap();
    assert!(!crate::web::CSS.contains("#msg"), "sign-in's stylesheet gives the message slot no colour of its own");
    let post = |nodes: serde_json::Value| {
        let (app, session) = (app.clone(), session.clone());
        let body = json!({"tenant": "t_acme", "nodes": nodes}).to_string();
        async move {
            call(&app, "POST", "/workload/owners", Some(&session), Some(Body::from(body)), "application/json").await
        }
    };
    let (k0, k1, k2) = (keys[0].fingerprint(), keys[1].fingerprint(), keys[2].fingerprint());
    let r = post(
        json!([{"kid": k0, "owner": "p_nathan"}, {"kid": k1, "owner": "p_someone"}, {"kid": k2, "owner": "p_nathan"}]),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["recorded"], json!(["agents"]));
    let skipped: Vec<&str> =
        r.body["skipped"].as_array().unwrap().iter().map(|s| s["node"].as_str().unwrap()).collect();
    assert_eq!(skipped, ["agents-desk", "agents-old"]);
    let pins = w.pinned().await;
    let of = |node: &str| pins.iter().find(|p| p.node == node).unwrap().clone();
    assert_eq!((of("agents").owner.as_deref(), of("agents").owner_at > 0), (Some("p_nathan"), true));
    assert_eq!((of("agents-desk").owner_at, of("agents-old").owner_at), (0, 0));
    // Once recorded, it isn't waiting any more: a second post records nothing.
    let r = post(json!([{"kid": k0, "owner": "p_nathan"}])).await;
    assert_eq!((r.body["recorded"].clone(), r.body["skipped"][0]["node"].clone()), (json!([]), json!("agents")));
    let events = seen.lock().unwrap().events.clone();
    assert_eq!(events.iter().filter(|e| e.starts_with("workload_owner_recorded")).count(), 1, "{events:?}");
    assert!(
        events.iter().any(|e| e.starts_with("detail:workload_owner_recorded node agents ")
            && e.contains("owner p_nathan")
            && e.contains("batch")),
        "{events:?}"
    );
}
