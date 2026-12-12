//! The put form (sc-10117, option C): a passkey's public key served to nodes only for a member of the tenant asked
//! about, an assertion a passkey makes over a put's challenge checking out with that key, the form for her own
//! machines (sealing keys from their bindings here, the bundle pinned by its hash), and the sealed put relayed for her.

use super::*;
use fleetlayer_secrets::workload as wl;
use openssl::{bn::BigNumContext, ec, ecdsa::EcdsaSig, nid::Nid};

/// The challenge a browser asks the passkey to sign for a put of `body`.
fn challenge(body: &str) -> Vec<u8> {
    Sha256::digest(fleetlayer_protocol::link::passkey_put_message(body.as_bytes())).to_vec()
}

#[tokio::test]
async fn a_passkeys_key_is_served_to_its_fleets_nodes_and_checks_an_assertion_over_a_put() {
    let dir = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let mut app = app(dir.path(), &control);
    Arc::get_mut(&mut app).unwrap().workload = Some(crate::workload::Workload::open(dir.path(), vec![]).unwrap());
    let mut passkey = SoftPasskey::new(true);
    let session = register(&app, &mut passkey).await;
    let (id, cred_id) = {
        let people = app.store.people.lock().await;
        let k = &people.people["p_a"].passkeys[0];
        (crate::passkeys::id_of(&k.passkey), k.passkey.cred_id().clone())
    };

    // For her fleet: the key. Another fleet, an ID nobody has, something that isn't an ID: the same 404.
    let r = call(&app, "GET", &format!("/workload/passkeys/t_acme/{id}"), None, None, "").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let key: fleetlayer_protocol::link::PasskeyKey = serde_json::from_value(r.body.clone()).unwrap();
    assert_eq!((key.tenant.as_str(), key.person.as_str(), key.alg.as_str()), ("t_acme", "p_a", "ES256"));
    assert_eq!(key.rp_id, app.settings.passkey_domain);
    for path in [
        format!("/workload/passkeys/t_other/{id}"),
        format!("/workload/passkeys/t_acme/{}", "0".repeat(64)),
        "/workload/passkeys/t_acme/nope".to_string(),
    ] {
        assert_eq!(call(&app, "GET", &path, None, None, "").await.status, StatusCode::NOT_FOUND, "{path}");
    }

    // The passkey signs a put's challenge as a browser asks it to; the assertion checks out with the served key, over
    // the authenticator data and the client data's hash, with the person present and verified, on this site.
    let body = r#"{"kind":"fleetlayer.dev/secret-put/1","target":"agents"}"#;
    let options = json!({"publicKey": {"challenge": B64.encode(challenge(body)), "rpId": key.rp_id, "timeout": 60000,
        "userVerification": "required", "allowCredentials": [{"type": "public-key", "id": B64.encode(AsRef::<[u8]>::as_ref(&cred_id))}]}});
    let cred =
        passkey.do_authentication(Url::parse(ORIGIN).unwrap(), serde_json::from_value(options).unwrap()).unwrap();
    let auth: Vec<u8> = cred.response.authenticator_data.to_vec();
    let client: Vec<u8> = cred.response.client_data_json.to_vec();
    let sig: Vec<u8> = cred.response.signature.to_vec();
    assert_eq!(
        hex::encode(Sha256::digest(AsRef::<[u8]>::as_ref(&cred.raw_id))),
        id,
        "the browser's ID for it is the served one"
    );
    let c: Value = serde_json::from_slice(&client).unwrap();
    // The software authenticator writes the origin as a URL (a trailing '/'); a browser writes the bare origin, which
    // is what nodes compare.
    assert_eq!(
        (c["type"].as_str(), c["origin"].as_str().map(|o| o.trim_end_matches('/'))),
        (Some("webauthn.get"), Some(ORIGIN))
    );
    assert_eq!(c["challenge"].as_str(), Some(B64.encode(challenge(body)).as_str()));
    assert_eq!(&auth[..32], &Sha256::digest(key.rp_id.as_bytes())[..]);
    assert_eq!(auth[32] & 0x05, 0x05, "present and verified");
    let group = ec::EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap();
    let point =
        ec::EcPoint::from_bytes(&group, &B64.decode(&key.key).unwrap(), &mut BigNumContext::new().unwrap()).unwrap();
    let public = ec::EcKey::from_public_key(&group, &point).unwrap();
    let mut msg = auth.clone();
    msg.extend_from_slice(&Sha256::digest(&client));
    let check = |m: &[u8]| EcdsaSig::from_der(&sig).unwrap().verify(&Sha256::digest(m), &public).unwrap();
    assert!(check(&msg));
    msg[40] ^= 1;
    assert!(!check(&msg));

    // Held (an invite's, waiting for the operator): not served.
    app.store.people.lock().await.people.get_mut("p_a").unwrap().passkeys[0].held = true;
    assert_eq!(
        call(&app, "GET", &format!("/workload/passkeys/t_acme/{id}"), None, None, "").await.status,
        StatusCode::NOT_FOUND
    );
    app.store.people.lock().await.people.get_mut("p_a").unwrap().passkeys[0].held = false;

    // The form: her machine, with the keys it bound here, and the sealing bundle pinned by its hash.
    let w = app.workload.as_ref().unwrap();
    let node_key = wl::NodeKey::load_or_create(&dir.path().join("node-sign-key")).unwrap();
    let pin = crate::workload::Pinned {
        node: "agents".into(),
        public_key: node_key.public(),
        tenant: "t_acme".into(),
        confirmed_by: "p_a".into(),
        confirmed_at: 1,
        enrolment: "e1".into(),
        owner: Some("p_a".into()),
        owner_at: 1,
    };
    w.pin_for_test(&node_key.fingerprint(), pin).await;
    let now = jiff::Timestamp::now().as_second();
    let (b, s) = node_key.sign_binding(&wl::Binding {
        tenant: "t_acme".into(),
        node: "agents".into(),
        kid: node_key.fingerprint(),
        x25519: "age1xnodekey".into(),
        pq: "age1pq1nodekey".into(),
        at: now,
    });
    w.keep_binding(&b, &s, now).await.unwrap();
    let signed_out = call(&app, "GET", "/account/secrets?node=agents", None, None, "").await;
    assert_eq!(signed_out.location.as_deref(), Some("/login?return=%2Faccount%2Fsecrets%3Fnode%3Dagents"));
    let req = Request::builder().uri("/account/secrets").header(header::COOKIE, &session).body(Body::empty()).unwrap();
    let resp = web::router(app.clone()).oneshot(req).await.unwrap();
    let csp = resp.headers()["content-security-policy"].to_str().unwrap().to_string();
    assert!(
        csp.contains("script-src 'self'")
            && csp.contains("connect-src 'self'")
            && csp.contains("frame-ancestors 'none'"),
        "{csp}"
    );
    let page = text_of(resp).await;
    assert!(
        page.contains("<strong>agents</strong>") && page.contains("age1pq1nodekey") && page.contains("age1xnodekey"),
        "{page}"
    );
    assert!(page.contains(&format!("integrity=\"{}\"", crate::workload::puts::age_integrity())), "{page}");
    assert!(page.contains("type=\"password\"") && page.contains("autocomplete=\"off\""), "{page}");
    let js = call(&app, "GET", "/account/secrets/age.js", None, None, "").await;
    assert_eq!(js.text, crate::workload::puts::AGE_JS);
    assert!(js.text.contains("fleetlayerSeal"));
    assert!(!page.contains("isn't yours"), "her own machine: no warning");
    // A link to someone else's machine in her fleet: shown, and said plainly whose it is.
    let theirs = wl::NodeKey::load_or_create(&dir.path().join("their-key")).unwrap();
    let pin = crate::workload::Pinned {
        node: "their-box".into(),
        public_key: theirs.public(),
        tenant: "t_acme".into(),
        confirmed_by: "p_a".into(),
        confirmed_at: 1,
        enrolment: "e1".into(),
        owner: Some("team:ops".into()),
        owner_at: 1,
    };
    w.pin_for_test(&theirs.fingerprint(), pin).await;
    let (b, s) = theirs.sign_binding(&wl::Binding {
        tenant: "t_acme".into(),
        node: "their-box".into(),
        kid: theirs.fingerprint(),
        x25519: "age1xtheirs".into(),
        pq: "age1pq1theirs".into(),
        at: now,
    });
    w.keep_binding(&b, &s, now).await.unwrap();
    let other = call(&app, "GET", "/account/secrets?node=their-box", Some(&session), None, "").await;
    assert!(other.text.contains("This machine isn't yours: it's team:ops&#39;s."), "{}", other.text);
    let mine = call(&app, "GET", "/account/secrets", Some(&session), None, "").await;
    assert!(mine.text.contains("<strong>agents</strong>") && !mine.text.contains("their-box"), "only hers unasked");
    // A put the machine confirmed ends on a done pane, not the form with a green line under it (sc-12723).
    assert!(mine.text.contains("function showDone(") && mine.text.contains("showDone('Secret put'"), "{}", mine.text);
    // Another machine of hers isn't enrolled: said so.
    let none = call(&app, "GET", "/account/secrets?node=laptop", Some(&session), None, "").await;
    assert!(none.text.contains("isn&#39;t enrolled"), "{}", none.text);

    // The sealed put, relayed for her: from this site's page only, signed in, a put (never a removal) to a tenant.
    let put = |action: &str| {
        json!({"tenant": "t_acme", "put": {"target": "agents", "name": "openai", "action": action, "sealed": "SEALED"}})
            .to_string()
    };
    let r =
        call(&app, "POST", "/account/secrets/put", Some(&session), Some(Body::from(put("put"))), "application/json")
            .await;
    assert_eq!((r.status, r.body["ok"].clone()), (StatusCode::OK, json!(true)), "{}", r.text);
    assert!(seen.lock().unwrap().events.contains(&"secret_put t_acme p_a agents SEALED".to_string()));
    let r =
        call(&app, "POST", "/account/secrets/put", Some(&session), Some(Body::from(put("remove"))), "application/json")
            .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = call(&app, "POST", "/account/secrets/put", None, Some(Body::from(put("put"))), "application/json").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let foreign = Request::builder()
        .method("POST")
        .uri("/account/secrets/put")
        .header(header::COOKIE, &session)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ORIGIN, "https://evil.example")
        .body(Body::from(put("put")))
        .unwrap();
    assert_eq!(web::router(app.clone()).oneshot(foreign).await.unwrap().status(), StatusCode::FORBIDDEN);
}
