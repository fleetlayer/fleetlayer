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
    assert_eq!(page.text.matches("type=\"checkbox\" checked").count(), 1, "only the matching key: {}", page.text);
    assert!(page.text.contains("matches the key it uses with Fleetlayer"), "{}", page.text);
    assert!(page.text.contains("knows this node by another key"), "{}", page.text);
    assert!(page.text.contains("no key on record"), "{}", page.text);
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
    assert!(page.text.contains("compare each fingerprint"), "{}", page.text);
}
