//! A person's devices as readers of what her machines seal for her (sc-10321): added by the phone's approver key and
//! her passkey, listed and removed by her (or an admin), and served only to her own machines.

use super::*;
use fleetlayer_protocol::seal_key::SealKeyAdd;
use fleetlayer_secrets::workload as wl;
use openssl::{ec, hash::MessageDigest, nid::Nid, pkey::PKey, sign::Signer};

/// A phone: its approver key (pinned as `key1`, A's) and what it signs.
struct Phone {
    key: PKey<openssl::pkey::Private>,
    public: String,
}

impl Phone {
    fn new() -> Phone {
        let group = ec::EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap();
        let k = ec::EcKey::generate(&group).unwrap();
        let mut ctx = openssl::bn::BigNumContext::new().unwrap();
        let public = k.public_key().to_bytes(&group, ec::PointConversionForm::UNCOMPRESSED, &mut ctx).unwrap();
        Phone { key: PKey::from_ec_key(k).unwrap(), public: base64::engine::general_purpose::STANDARD.encode(public) }
    }

    /// The add's query string: the body as signed, its signature, the app's callback.
    fn add(&self, a: &SealKeyAdd) -> String {
        let body = serde_json::to_vec(a).unwrap();
        let mut s = Signer::new(MessageDigest::sha256(), &self.key).unwrap();
        s.update(&fleetlayer_protocol::seal_key::message(&body)).unwrap();
        format!("body={}&sig={}&callback=ai.fleetlayer.mobile", B64.encode(&body), B64.encode(s.sign_to_vec().unwrap()))
    }
}

fn recipient(c: char) -> String {
    format!("age1pq1{}", c.to_string().repeat(1900))
}

fn json_of(query: &str) -> String {
    let get = |k: &str| query.split('&').find_map(|p| p.strip_prefix(&format!("{k}="))).unwrap().to_string();
    json!({"body": get("body"), "sig": get("sig"), "callback": get("callback")}).to_string()
}

fn signed_form(k: &wl::NodeKey, node: &str, aud: &str) -> String {
    let (r, s) = k.sign(&wl::Request {
        purpose: "devices".into(),
        node: node.into(),
        kid: k.fingerprint(),
        aud: aud.into(),
        iat: jiff::Timestamp::now().as_second(),
        nonce: wl::nonce(),
        public_key: None,
        approval: None,
    });
    format!("request={r}&signature={s}")
}

#[tokio::test]
async fn a_phone_is_added_with_its_approver_key_and_her_passkey_and_only_her_machines_hear_of_it() {
    let dir = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let mut app = app(dir.path(), &control);
    Arc::get_mut(&mut app).unwrap().workload = Some(crate::workload::Workload::open(dir.path(), vec![]).unwrap());
    let w = app.workload.as_ref().unwrap();
    let phone = Phone::new();
    w.pin_approver("key1", "t_acme", "p_a", &phone.public).await.unwrap();
    let issuer = app.settings.issuer.clone();
    let add = |name: &str, r: String| SealKeyAdd {
        v: 1,
        issuer: issuer.clone(),
        tenant: "t_acme".into(),
        person: "p_a".into(),
        approver_key: "key1".into(),
        recipient: r,
        name: name.into(),
        at: crate::store::now_ms(),
    };
    let q = phone.add(&add("A's phone", recipient('q')));

    // Signed out: asked for a passkey, coming back to the same add.
    let r = call(&app, "GET", &format!("/account/devices/add?{q}"), None, None, "").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert!(r.text.contains("/login?return=%2Faccount%2Fdevices%2Fadd"), "{}", r.text);
    // A callback the app doesn't use: refused before anything else.
    let r = call(&app, "GET", &format!("/account/devices/add?{}", q.replace("ai.fleetlayer.mobile", "https")), None, None, "")
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text);

    let mut passkey = SoftPasskey::new(true);
    let session = register(&app, &mut passkey).await;
    let page = call(&app, "GET", &format!("/account/devices/add?{q}"), Some(&session), None, "").await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    let print = crate::workload::devices::fingerprint(&recipient('q'));
    assert!(page.text.contains("A&#39;s phone") && page.text.contains(&print), "{}", page.text);
    assert!(page.text.contains("only you can read them"), "{}", page.text);
    // The script holds the values as JSON a browser runs, never as HTML entities (which a script never decodes).
    let script = page.text.split("<script>").nth(1).unwrap();
    assert!(script.contains("JSON.stringify({\"body\":\"") && !script.contains("&quot;"), "{script}");

    let post = |body: String| {
        let (app, session) = (app.clone(), session.clone());
        async move { call(&app, "POST", "/account/devices/add", Some(&session), Some(Body::from(body)), "application/json").await }
    };
    // Signed over another body (the recipient swapped after signing): refused.
    let mut forged: Value = serde_json::from_str(&json_of(&q)).unwrap();
    let other = phone.add(&add("A's phone", recipient('p')));
    forged["body"] = serde_json::from_str::<Value>(&json_of(&other)).unwrap()["body"].clone();
    let r = post(forged.to_string()).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text);
    assert!(r.text.contains("wasn't signed by"), "{}", r.text);
    // Another fleet's sign-in, another person, an old signature, a key that isn't hers: refused.
    for bad in [
        SealKeyAdd { issuer: "https://other.example".into(), ..add("x", recipient('q')) },
        SealKeyAdd { person: "p_two".into(), ..add("x", recipient('q')) },
        SealKeyAdd { at: crate::store::now_ms() - 11 * 60_000, ..add("x", recipient('q')) },
        SealKeyAdd { approver_key: "key_removed".into(), ..add("x", recipient('q')) },
    ] {
        let r = post(json_of(&phone.add(&bad))).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{bad:?}: {}", r.text);
    }
    // A valid add posted from another site's page: refused.
    let foreign = Request::builder()
        .method("POST")
        .uri("/account/devices/add")
        .header(header::COOKIE, &session)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ORIGIN, "https://evil.example")
        .body(Body::from(json_of(&q)))
        .unwrap();
    let r = web::router(app.clone()).oneshot(foreign).await.unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);

    let r = post(json_of(&q)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["redirect"], json!("ai.fleetlayer.mobile://seal-key?status=added"));
    // The same phone's new key replaces its last one.
    let r = post(json_of(&phone.add(&add("A's phone", recipient('z'))))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let events = seen.lock().unwrap().events.clone();
    assert_eq!(events.iter().filter(|e| e.starts_with("seal_key_added")).count(), 2, "{events:?}");

    // Her machine hears of it; a machine of someone else's, or nobody's, gets the same 403 as an unknown key.
    let pin = |node: &str, owner: Option<&str>, k: &wl::NodeKey| crate::workload::Pinned {
        node: node.into(),
        public_key: k.public(),
        tenant: "t_acme".into(),
        confirmed_by: "p_a".into(),
        confirmed_at: 1,
        enrolment: "e1".into(),
        owner: owner.map(Into::into),
        owner_at: 1,
    };
    let keys: Vec<wl::NodeKey> =
        (0..4).map(|i| wl::NodeKey::load_or_create(&dir.path().join(format!("k{i}"))).unwrap()).collect();
    w.pin_for_test(&keys[0].fingerprint(), pin("agents", Some("p_a"), &keys[0])).await;
    w.pin_for_test(&keys[1].fingerprint(), pin("agents-two", Some("p_two"), &keys[1])).await;
    w.pin_for_test(&keys[2].fingerprint(), pin("agents-none", None, &keys[2])).await;
    let ask = |k: &wl::NodeKey, node: &str, aud: &str| {
        let (app, body) = (app.clone(), signed_form(k, node, aud));
        async move { call(&app, "POST", "/workload/devices", None, Some(Body::from(body)), "application/x-www-form-urlencoded").await }
    };
    let r = ask(&keys[0], "agents", "p_a").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.body["owner"], json!("p_a"));
    assert_eq!(r.body["version"], json!(2));
    assert_eq!(r.body["devices"].as_array().unwrap().len(), 1, "replaced, not added: {}", r.text);
    assert_eq!(r.body["devices"][0]["recipient"], json!(recipient('z')));
    for (k, node, aud) in [(&keys[1], "agents-two", "p_a"), (&keys[2], "agents-none", "p_a"), (&keys[3], "agents-x", "p_a")] {
        let r = ask(k, node, aud).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{node}: {}", r.text);
    }
    assert_eq!(ask(&keys[1], "agents-two", "p_two").await.body["devices"], json!([]), "hers is empty");

    // She removes it on her devices page (her passkey still fresh); the version only goes up.
    let list = call(&app, "GET", "/account/devices", Some(&session), None, "").await;
    assert!(list.text.contains("A&#39;s phone") && list.text.contains("data-remove"), "{}", list.text);
    let body = json!({"tenant": "t_acme", "person": "p_a", "approverKey": "key1"}).to_string();
    let r = call(&app, "POST", "/account/devices/remove", Some(&session), Some(Body::from(body.clone())), "application/json").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let r = ask(&keys[0], "agents", "p_a").await;
    assert_eq!((r.body["version"].clone(), r.body["devices"].clone()), (json!(3), json!([])));
    let r = call(&app, "POST", "/account/devices/remove", Some(&session), Some(Body::from(body)), "application/json").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.text);
    assert!(seen.lock().unwrap().events.iter().any(|e| e.starts_with("seal_key_removed")));
    // The first link, shown again after she removed the phone: refused, so an old key can't come back.
    let r = post(json_of(&q)).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.text);
    assert!(r.text.contains("used already"), "{}", r.text);
    // Her own machine asking about someone else: the same 403.
    assert_eq!(ask(&keys[0], "agents", "p_two").await.status, StatusCode::FORBIDDEN);
}

/// An approver key pinned in another fleet doesn't add a device here; ten is the most; only she or an admin of the
/// fleet removes one.
#[tokio::test]
async fn a_key_from_another_fleet_the_cap_and_who_removes() {
    let dir = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let mut app = app(dir.path(), &control);
    Arc::get_mut(&mut app).unwrap().workload = Some(crate::workload::Workload::open(dir.path(), vec![]).unwrap());
    let w = app.workload.as_ref().unwrap();
    let phone = Phone::new();
    w.pin_approver("key1", "t_home", "p_a", &phone.public).await.unwrap();
    let mut passkey = SoftPasskey::new(true);
    let session = register(&app, &mut passkey).await;
    let a = |kid: &str, at: i64| SealKeyAdd {
        v: 1,
        issuer: app.settings.issuer.clone(),
        tenant: "t_acme".into(),
        person: "p_a".into(),
        approver_key: kid.into(),
        recipient: recipient('q'),
        name: "A's phone".into(),
        at,
    };
    let now = crate::store::now_ms();
    let post = |body: String| {
        let (app, session) = (app.clone(), session.clone());
        async move { call(&app, "POST", "/account/devices/add", Some(&session), Some(Body::from(body)), "application/json").await }
    };
    let r = post(json_of(&phone.add(&a("key1", now)))).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "pinned in another fleet: {}", r.text);
    // Ten others already: the eleventh waits for a removal.
    for i in 0..10 {
        w.devices.add(&a(&format!("k{i}"), now), now).await.unwrap();
    }
    let err = w.devices.add(&a("k10", now), now).await.unwrap_err();
    assert!(err.contains("remove one first"), "{err}");
    // Someone else's device (p_two's): not hers, and she isn't on the fleet's admin list yet.
    w.devices.add(&SealKeyAdd { person: "p_two".into(), ..a("t1", now) }, now).await.unwrap();
    let remove = |person: &str, kid: &str| {
        let (app, session) = (app.clone(), session.clone());
        let body = json!({"tenant": "t_acme", "person": person, "approverKey": kid}).to_string();
        async move { call(&app, "POST", "/account/devices/remove", Some(&session), Some(Body::from(body)), "application/json").await }
    };
    assert_eq!(remove("p_two", "t1").await.status, StatusCode::FORBIDDEN);
    crate::admins::add(dir.path(), "t_acme", "p_a", "operator").unwrap();
    let r = remove("p_two", "t1").await;
    assert_eq!(r.status, StatusCode::OK, "an admin removes it: {}", r.text);
    let events = seen.lock().unwrap().events.clone();
    assert!(events.iter().any(|e| e.starts_with("detail:seal_key_removed") && e.contains("by p_a")), "{events:?}");
}

/// A device whose approver key the control plane took away stops being a reader: her machines aren't told of it.
#[tokio::test]
async fn a_device_whose_approver_key_was_removed_is_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let mut app = app(dir.path(), &control);
    Arc::get_mut(&mut app).unwrap().workload = Some(crate::workload::Workload::open(dir.path(), vec![]).unwrap());
    let w = app.workload.as_ref().unwrap();
    let phone = Phone::new();
    // Pinned while it counted; the control plane now says it was removed.
    w.pin_approver("key_removed", "t_acme", "p_a", &phone.public).await.unwrap();
    w.pin_approver("key1", "t_acme", "p_a", &phone.public).await.unwrap();
    let mut passkey = SoftPasskey::new(true);
    let session = register(&app, &mut passkey).await;
    let a = SealKeyAdd {
        v: 1,
        issuer: app.settings.issuer.clone(),
        tenant: "t_acme".into(),
        person: "p_a".into(),
        approver_key: "key1".into(),
        recipient: recipient('q'),
        name: "A's phone".into(),
        at: crate::store::now_ms(),
    };
    let r = call(&app, "POST", "/account/devices/add", Some(&session), Some(Body::from(json_of(&phone.add(&a)))), "application/json")
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    // Kept as if it had been added under key_removed while it still counted.
    w.devices.add(&SealKeyAdd { approver_key: "key_removed".into(), recipient: recipient('p'), ..a }, 1).await.unwrap();
    let k = wl::NodeKey::load_or_create(&dir.path().join("k")).unwrap();
    w.pin_for_test(
        &k.fingerprint(),
        crate::workload::Pinned {
            node: "agents".into(),
            public_key: k.public(),
            tenant: "t_acme".into(),
            confirmed_by: "p_a".into(),
            confirmed_at: 1,
            enrolment: "e1".into(),
            owner: Some("p_a".into()),
            owner_at: 1,
        },
    )
    .await;
    let r = call(&app, "POST", "/workload/devices", None, Some(Body::from(signed_form(&k, "agents", "p_a"))), "application/x-www-form-urlencoded")
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let devices = r.body["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 1, "{}", r.text);
    assert_eq!(devices[0]["recipient"], json!(recipient('q')));
    assert_eq!(r.body["version"], json!(3), "the drop is a change: {}", r.text);
}

/// Her passkey used a few minutes before the phone signed (at /stepup, just before the app offers the add): the page
/// asks for it again, never "too old" with no way on (hosted audit, sc-10321).
#[tokio::test]
async fn a_passkey_used_before_the_phone_signed_is_asked_for_again() {
    let dir = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let mut app = app(dir.path(), &control);
    Arc::get_mut(&mut app).unwrap().workload = Some(crate::workload::Workload::open(dir.path(), vec![]).unwrap());
    let w = app.workload.as_ref().unwrap();
    let phone = Phone::new();
    w.pin_approver("key1", "t_acme", "p_a", &phone.public).await.unwrap();
    let mut passkey = SoftPasskey::new(true);
    let session = register(&app, &mut passkey).await;
    // Used five minutes ago: still fresh for other pages, but before the phone signed.
    for s in app.store.sessions.lock().await.sessions.values_mut() {
        s.verified_at -= 5 * 60_000;
    }
    let a = SealKeyAdd {
        v: 1,
        issuer: app.settings.issuer.clone(),
        tenant: "t_acme".into(),
        person: "p_a".into(),
        approver_key: "key1".into(),
        recipient: recipient('q'),
        name: "A's phone".into(),
        at: crate::store::now_ms(),
    };
    let q = phone.add(&a);
    let page = call(&app, "GET", &format!("/account/devices/add?{q}"), Some(&session), None, "").await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    assert!(page.text.contains("Sign in with your passkey") && !page.text.contains("too old"), "{}", page.text);
    let r = call(&app, "POST", "/account/devices/add", Some(&session), Some(Body::from(json_of(&q))), "application/json").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.text);
}
