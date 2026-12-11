//! Confirming many nodes' keys at once (sc-11680): the list of nodes waiting, ticked where the key matches the one the
//! node proved to the control plane, and one passkey sign-in confirming the ticked ones.

use super::owner::{post_form, signed_form};
use super::*;
use fleetlayer_secrets::workload as wl;

/// Every node waiting in the admin's fleet is listed; one whose key matches the control plane's is ticked, one with
/// another key or none on record is listed unticked with why, and a name that isn't the fleet's isn't listed at all.
/// One post confirms what's still waiting and asked before the passkey was used, each with its audit event.
#[tokio::test]
async fn an_admin_confirms_every_waiting_node_with_one_passkey_sign_in() {
    let dir = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let mut app = app(dir.path(), &control);
    Arc::get_mut(&mut app).unwrap().workload = Some(crate::workload::Workload::open(dir.path(), vec![]).unwrap());
    let key = |n: &str| wl::NodeKey::load_or_create(&dir.path().join(format!("key-{n}"))).unwrap();
    let (agents, desk, fresh, stranger, late) = (key("a"), key("d"), key("f"), key("s"), key("l"));
    {
        let mut s = seen.lock().unwrap();
        s.sign_keys.insert("agents".into(), agents.public());
        s.sign_keys.insert("agents-desk".into(), key("other").public());
    }
    let enrol = |k: &wl::NodeKey, node: &str| {
        let (app, form) = (app.clone(), signed_form(k, "enrol", node, "", &wl::nonce()));
        async move {
            let r = post_form(&app, "/workload/enrol", form).await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.text);
            r
        }
    };
    let first = enrol(&agents, "agents").await;
    assert!(first.body["confirmUrl"].as_str().unwrap().contains("/workload/confirm?code="), "{}", first.text);
    // Asking again keeps the same request waiting, and points at the list.
    let again = enrol(&agents, "agents").await;
    assert!(again.body["confirmUrl"].as_str().unwrap().ends_with("/workload/confirm"), "{}", again.text);
    enrol(&desk, "agents-desk").await;
    enrol(&fresh, "agents-fresh").await;
    enrol(&stranger, "intruder").await;
    let mut passkey = SoftPasskey::new(true);
    let session = register(&app, &mut passkey).await;
    crate::admins::add(dir.path(), "t_acme", "p_a", "operator").unwrap();
    // Signed out: the way in.
    let page = call(&app, "GET", "/workload/confirm", None, None, "").await;
    assert!(page.text.contains("Sign in with your passkey"), "{}", page.text);
    let page = call(&app, "GET", "/workload/confirm", Some(&session), None, "").await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    fleetlayer_web::check_page(&page.text, None).unwrap();
    for n in ["agents", "agents-desk", "agents-fresh"] {
        assert!(page.text.contains(&format!("<strong>{n}</strong>")), "{n}: {}", page.text);
    }
    assert!(!page.text.contains("intruder"), "a name that isn't the fleet's isn't listed: {}", page.text);
    // Nor counted: on a shared sign-in service, a count would tell how many machines wait in other fleets (sc-11828).
    assert!(!page.text.contains("more request") && !page.text.contains("nearly full"), "{}", page.text);
    assert_eq!(page.text.matches("type=\"checkbox\" checked").count(), 1, "only the matching key: {}", page.text);
    assert!(page.text.contains("knows this machine by another key"), "{}", page.text);
    assert!(page.text.contains("no key on record"), "{}", page.text);
    assert!(page.text.contains(">Confirm 1 machine<"), "the button counts the ticks: {}", page.text);
    // The owner by handle; its ID stays in the row's data, never on screen.
    assert!(!page.text.contains("(p_nathan)"), "{}", page.text);
    // A node that asks after the passkey was used isn't vouched for by it.
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    enrol(&late, "agents-late").await;
    let item = |k: &wl::NodeKey, node: &str| json!({"node": node, "kid": k.fingerprint(), "owner": "p_nathan"});
    let body = json!({"tenant": "t_acme", "nodes": [item(&agents, "agents"), item(&desk, "agents-desk"),
        item(&late, "agents-late"), item(&stranger, "agents-fresh")]})
    .to_string();
    let r =
        call(&app, "POST", "/workload/confirm_many", None, Some(Body::from(body.clone())), "application/json").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.text);
    let r =
        call(&app, "POST", "/workload/confirm_many", Some(&session), Some(Body::from(body)), "application/json").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["confirmed"], json!(["agents", "agents-desk"]), "{}", r.text);
    let skipped: Vec<(&str, &str)> = r.body["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["node"].as_str().unwrap(), s["why"].as_str().unwrap()))
        .collect();
    assert_eq!(skipped[0].0, "agents-late");
    assert!(skipped[0].1.contains("asked after you signed in"), "{skipped:?}");
    assert_eq!(skipped[1], ("agents-fresh", "it isn't waiting now"), "another key than the one waiting");
    let pins = app.workload.as_ref().unwrap().pinned().await;
    let pinned: Vec<&str> = pins.iter().map(|p| p.node.as_str()).collect();
    assert!(pinned.contains(&"agents") && pinned.contains(&"agents-desk") && pins.len() == 2, "{pinned:?}");
    assert!(pins.iter().all(|p| p.owner.as_deref() == Some("p_nathan") && p.confirmed_by == "p_a"));
    let events = seen.lock().unwrap().events.clone();
    let batch = events.iter().filter(|e| e.starts_with("detail:workload_key_confirmed") && e.contains("batch"));
    assert_eq!(batch.count(), 2, "{events:?}");
    // Confirmed: no longer listed, and asking again says it's trusted.
    let page = call(&app, "GET", "/workload/confirm", Some(&session), None, "").await;
    assert!(!page.text.contains("<strong>agents</strong>") && page.text.contains("agents-fresh"), "{}", page.text);
    assert_eq!(enrol(&agents, "agents").await.body["pinned"], true);
}

/// With a control plane the sign-in service doesn't trust (a hosted one), its word for a node's key ticks nothing: the
/// admin compares each fingerprint.
#[tokio::test]
async fn an_untrusted_control_plane_ticks_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let mut app = app(dir.path(), &control);
    let mut w = crate::workload::Workload::open(dir.path(), vec![]).unwrap();
    w.untrusted_control_plane = true;
    Arc::get_mut(&mut app).unwrap().workload = Some(w);
    let agents = wl::NodeKey::load_or_create(&dir.path().join("key-a")).unwrap();
    seen.lock().unwrap().sign_keys.insert("agents".into(), agents.public());
    let r = post_form(&app, "/workload/enrol", signed_form(&agents, "enrol", "agents", "", &wl::nonce())).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let mut passkey = SoftPasskey::new(true);
    let session = register(&app, &mut passkey).await;
    crate::admins::add(dir.path(), "t_acme", "p_a", "operator").unwrap();
    let page = call(&app, "GET", "/workload/confirm", Some(&session), None, "").await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    assert!(page.text.contains("<strong>agents</strong>"), "{}", page.text);
    assert!(!page.text.contains(" checked"), "{}", page.text);
    assert!(page.text.contains("so nothing comes ticked"), "{}", page.text);
    assert!(!page.text.contains("another key") && !page.text.contains("no key on record"), "no verdict: {}", page.text);
    assert!(page.text.contains("Tick a machine to confirm") && page.text.contains(" disabled>"), "{}", page.text);
    // Confirming them all ends on a done pane, not the finished form (DESIGN.md, "A finished task ends on a done
    // pane"): the script swaps the card for the done mark and a heading.
    assert!(page.text.contains("mark is-ok") && page.text.contains("Machines confirmed"), "{}", page.text);
}

/// A key that replaces one already confirmed for its node is never ticked, even when the control plane vouches for it:
/// a lying plane could otherwise take over an existing node with an admin's routine click (hosted audit, sc-11713).
#[tokio::test]
async fn a_key_that_replaces_a_confirmed_one_isnt_ticked() {
    let dir = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let mut app = app(dir.path(), &control);
    Arc::get_mut(&mut app).unwrap().workload = Some(crate::workload::Workload::open(dir.path(), vec![]).unwrap());
    let (old, new) = (
        wl::NodeKey::load_or_create(&dir.path().join("key-old")).unwrap(),
        wl::NodeKey::load_or_create(&dir.path().join("key-new")).unwrap(),
    );
    seen.lock().unwrap().sign_keys.insert("agents".into(), old.public());
    let enrol =
        |k: &wl::NodeKey| post_form(&app, "/workload/enrol", signed_form(k, "enrol", "agents", "", &wl::nonce()));
    assert_eq!(enrol(&old).await.status, StatusCode::OK);
    let mut passkey = SoftPasskey::new(true);
    let session = register(&app, &mut passkey).await;
    crate::admins::add(dir.path(), "t_acme", "p_a", "operator").unwrap();
    let body =
        json!({"tenant": "t_acme", "nodes": [{"node": "agents", "kid": old.fingerprint(), "owner": "p_nathan"}]});
    let r = call(
        &app,
        "POST",
        "/workload/confirm_many",
        Some(&session),
        Some(Body::from(body.to_string())),
        "application/json",
    )
    .await;
    assert_eq!(r.body["confirmed"], json!(["agents"]), "{}", r.text);
    // The plane now names a new key for it, and a request with that key waits.
    seen.lock().unwrap().sign_keys.insert("agents".into(), new.public());
    assert_eq!(enrol(&new).await.status, StatusCode::OK);
    let page = call(&app, "GET", "/workload/confirm", Some(&session), None, "").await;
    assert!(page.text.contains(&new.fingerprint()), "{}", page.text);
    assert!(!page.text.contains(" checked"), "{}", page.text);
    assert!(page.text.contains("It replaces the key"), "{}", page.text);
}

/// A request kept waiting by asking again lapses a day after it was first made, so one address can't hold the list's
/// room forever (hosted audit, sc-11713).
#[tokio::test]
async fn a_waiting_request_lapses_a_day_after_it_was_made() {
    let dir = tempfile::tempdir().unwrap();
    let w = crate::workload::Workload::open(dir.path(), vec![]).unwrap();
    let k = wl::NodeKey::load_or_create(&dir.path().join("key")).unwrap();
    let (day, step) = (24 * 60 * 60_000, 10 * 60_000);
    assert!(w.start_enrolment("agents", k.public(), &k.fingerprint(), 0).await.unwrap().is_some());
    let mut now = step;
    while now < day {
        assert!(w.start_enrolment("agents", k.public(), &k.fingerprint(), now).await.unwrap().is_none(), "{now}");
        now += step;
    }
    assert!(w.waiting_enrolments(day).await.is_empty(), "lapsed however often it asked");
    assert!(w.start_enrolment("agents", k.public(), &k.fingerprint(), day).await.unwrap().is_some(), "a new request");
}

/// A list three-quarters full says new machines may be refused, without a count of the requests it doesn't show: on a
/// sign-in service several organisations share, that count would reveal the others' waiting machines (sc-11828).
#[tokio::test]
async fn a_nearly_full_list_says_so_without_counting_other_fleets_requests() {
    let dir = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let mut app = app(dir.path(), &control);
    Arc::get_mut(&mut app).unwrap().workload = Some(crate::workload::Workload::open(dir.path(), vec![]).unwrap());
    let w = app.workload.as_ref().unwrap();
    let now = crate::store::now_ms();
    let full = crate::workload::PENDING_MAX * 3 / 4;
    for i in 0..full - 1 {
        w.start_enrolment(&format!("elsewhere-{i}"), format!("pk{i}"), &format!("SHA256:{i:04}"), now).await.unwrap();
    }
    let mut passkey = SoftPasskey::new(true);
    let session = register(&app, &mut passkey).await;
    crate::admins::add(dir.path(), "t_acme", "p_a", "operator").unwrap();
    let page = call(&app, "GET", "/workload/confirm", Some(&session), None, "").await;
    assert!(!page.text.contains("nearly full"), "one short of three-quarters: {}", page.text);
    w.start_enrolment("elsewhere-last", "pk".into(), "SHA256:last", now).await.unwrap();
    let page = call(&app, "GET", "/workload/confirm", Some(&session), None, "").await;
    assert!(page.text.contains("The waiting list is nearly full"), "{}", page.text);
    assert!(
        !page.text.contains("elsewhere") && !page.text.contains("more request"),
        "no names, no count: {}",
        page.text
    );
    fleetlayer_web::check_page(&page.text, None).unwrap();
}
