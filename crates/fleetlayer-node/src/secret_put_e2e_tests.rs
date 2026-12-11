//! A phone's secret put end to end through the node (sc-10389): sealed with both of the node's keys as the app seals
//! it, signed by the phone's approver key under the device domain, and opened by `receive` against a stand-in sign-in
//! service, which names the node's tenant and owner and the approver keys it pinned.

use std::collections::HashMap;
use std::sync::Arc;

use base64::Engine;
use fleetlayer_protocol::link::{DeviceSigner, PutAction, SecretDeliver, SecretPlain, SignedPut};
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
use serde_json::{Value, json};

use super::*;

/// The tenant every stand-in names: the node remembers its tenant once per process, and the other tests' stand-ins
/// say "t" too.
const TENANT: &str = "t";

struct Phone {
    key: EcdsaKeyPair,
    rng: ring::rand::SystemRandom,
}

impl Phone {
    fn new() -> Phone {
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng).unwrap();
        Phone { key, rng }
    }

    fn public(&self) -> String {
        base64::engine::general_purpose::STANDARD.encode(self.key.public_key().as_ref())
    }

    fn sign(&self, msg: &[u8]) -> String {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(self.key.sign(&self.rng, msg).unwrap().as_ref())
    }
}

/// A stand-in sign-in service. `owners` names each node's owner (a node it doesn't list can't be checked: 503);
/// `keys` the approver keys it pinned, each with its tenant, person and public key.
async fn sign_in(
    owners: HashMap<&'static str, Option<&'static str>>,
    keys: Vec<(&'static str, &'static str, &'static str, String)>,
) -> String {
    sign_in_with(owners, keys, Arc::new(std::sync::Mutex::new(vec![])), Vouches::default()).await
}

/// Phones' messages keys' vouches the stand-in serves, by approver key: `(body, sig)`, base64url.
type Vouches = Arc<std::sync::Mutex<HashMap<String, (String, String)>>>;

/// [`sign_in`], also serving the passkeys in `passkeys` and the messages keys in `vouches` (which a test can change
/// while it runs).
async fn sign_in_with(
    owners: HashMap<&'static str, Option<&'static str>>,
    keys: Vec<(&'static str, &'static str, &'static str, String)>,
    passkeys: Arc<std::sync::Mutex<Vec<l::PasskeyKey>>>,
    vouches: Vouches,
) -> String {
    use axum::extract::{Form, Path};
    use axum::http::StatusCode;
    use axum::routing::{get, post};
    let request = |f: &HashMap<String, String>| -> Value {
        let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(&f["request"]).unwrap();
        serde_json::from_slice(&raw).unwrap()
    };
    let router = axum::Router::new()
        .route(
            "/workload/whoami",
            post(move |Form(f): Form<HashMap<String, String>>| async move {
                let req = request(&f);
                axum::Json(json!({"tenant": TENANT, "node": req["node"]}))
            }),
        )
        .route(
            "/workload/owner",
            post(move |Form(f): Form<HashMap<String, String>>| async move {
                let req = request(&f);
                let node = req["aud"].as_str().unwrap_or_default().to_string();
                match owners.get(node.as_str()) {
                    // Asked about itself, a node gets its own key's pin, which the answer names.
                    Some(owner) => {
                        let kid = if req["aud"] == req["node"] { req["kid"].clone() } else { Value::Null };
                        (
                            StatusCode::OK,
                            axum::Json(json!({"node": node, "kid": kid, "pinned": true, "owner": owner, "ownerAt": 1})),
                        )
                    }
                    None => (StatusCode::SERVICE_UNAVAILABLE, axum::Json(json!({"error": "down"}))),
                }
            }),
        )
        .route(
            "/workload/approver_keys/{key}",
            get(move |Path(key): Path<String>| {
                let found = keys.iter().find(|k| k.0 == key).cloned();
                async move {
                    match found {
                        Some((id, tenant, person, sign_key)) => (
                            StatusCode::OK,
                            axum::Json(json!({"key": id, "tenant": tenant, "person": person, "signKey": sign_key})),
                        ),
                        None => (StatusCode::NOT_FOUND, axum::Json(json!({}))),
                    }
                }
            }),
        )
        .route(
            "/workload/messages_keys/{key}",
            get(move |Path(key): Path<String>| {
                let found = vouches.lock().unwrap().get(&key).cloned();
                async move {
                    match found {
                        Some((body, sig)) => {
                            (StatusCode::OK, axum::Json(json!({"key": key, "body": body, "sig": sig})))
                        }
                        None => (StatusCode::NOT_FOUND, axum::Json(json!({}))),
                    }
                }
            }),
        )
        .route(
            "/workload/passkeys/{tenant}/{id}",
            get(move |Path((tenant, id)): Path<(String, String)>| {
                let found = passkeys.lock().unwrap().iter().find(|k| k.passkey == id && k.tenant == tenant).cloned();
                async move {
                    match found {
                        Some(k) => (StatusCode::OK, axum::Json(serde_json::to_value(k).unwrap())),
                        None => (StatusCode::NOT_FOUND, axum::Json(json!({}))),
                    }
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    addr
}

/// A node named `name` (owners are remembered per process by name, so each case has its own), with its sign-in
/// service and whom else it takes puts from.
fn node_at(dir: &std::path::Path, name: &str, issuer: &str, put_from: &[&str]) -> Arc<Node> {
    let mut node = Node::for_test(dir);
    let n = Arc::get_mut(&mut node).unwrap();
    n.name = name.to_string();
    n.workload_identity = Some(crate::config::IdentityConfig {
        issuer: issuer.to_string(),
        put_secrets_from: put_from.iter().map(|p| p.to_string()).collect(),
    });
    node
}

/// What the app puts: `openai` for `target`, from `person`'s device with approver key `key`.
fn plain(target: &str, person: &str, nonce: &str) -> SecretPlain {
    SecretPlain {
        kind: SecretPlain::KIND.into(),
        action: PutAction::Put,
        target: target.into(),
        name: "openai".into(),
        signer: l::person_signer(person),
        value: "sk-".to_string() + &"v".repeat(20),
        at: now_ms(),
        nonce: nonce.into(),
        env: Some("OPENAI_API_KEY".into()),
        file: None,
        session: None,
        tenant: Some(TENANT.into()),
    }
}

/// Sealed to `node`'s two keys as the app seals it, with the device's signature, and delivered as the plane relays a
/// person's put (`by` `person:<id>`).
fn sealed(node: &Node, p: &SecretPlain, device: DeviceSigner, sig: String) -> SecretDeliver {
    let signed = SignedPut { body: serde_json::to_string(p).unwrap(), sig, device: Some(device), passkey: None };
    let bytes = serde_json::to_vec(&signed).unwrap();
    let sealed = crate::pq::seal_nested(&node.identity.to_public().to_string(), &node.pq_public_key, &bytes).unwrap();
    SecretDeliver { name: p.name.clone(), action: p.action, sealed, by: p.signer.clone() }
}

fn signed_by(phone: &Phone, p: &SecretPlain) -> String {
    phone.sign(&l::device_put_message(serde_json::to_string(p).unwrap().as_bytes()))
}

fn device(person: &str, key: &str) -> DeviceSigner {
    DeviceSigner { person: person.into(), approver_key: key.into() }
}

#[tokio::test]
async fn a_phones_put_is_opened_checked_and_stored_only_when_everything_holds() {
    crate::test_watchdog::watch();
    let (phone, other) = (Phone::new(), Phone::new());
    let owners = HashMap::from([
        ("e2e-hers", Some("p_a")),
        ("e2e-his", Some("p_b")),
        ("e2e-listed", Some("p_b")),
        ("e2e-nobodys", None),
    ]);
    let keys = vec![
        ("apk_a", TENANT, "p_a", phone.public()),
        ("apk_elsewhere", "t_other", "p_a", phone.public()),
        ("apk_b", TENANT, "p_b", phone.public()),
    ];
    let issuer = sign_in(owners, keys).await;
    let homes: Vec<_> = (0..5).map(|_| tempfile::tempdir().unwrap()).collect();
    let hers = node_at(homes[0].path(), "e2e-hers", &issuer, &[]);

    // Her phone, her machine: opened, checked, stored, with a receipt only a holder of the node's keys could make.
    let p = plain("e2e-hers", "p_a", "n1");
    let d = sealed(&hers, &p, device("p_a", "apk_a"), signed_by(&phone, &p));
    let r = deliver(&hers, d.clone()).await;
    assert!(r.ok, "{:?}", r.error);
    assert_eq!(r.receipt.as_deref(), Some(receipt("n1").as_str()));
    let held = metas(homes[0].path());
    assert_eq!(held["openai"].by, "person:p_a");
    // The same sealed copy again (a replay): refused.
    let r = deliver(&hers, d).await;
    assert!(r.error.as_deref().unwrap_or_default().contains("same time or later"), "{r:?}");

    let refused = |node: &Arc<Node>, d: SecretDeliver, why: &'static str| {
        let node = node.clone();
        async move {
            let r = deliver(&node, d).await;
            let e = r.error.unwrap_or_default();
            assert!(!r.ok && e.contains(why), "expected {why:?}, got {e:?}");
        }
    };
    // Signed by another key than the one the sign-in service pinned.
    let p = plain("e2e-hers", "p_a", "n2");
    refused(&hers, sealed(&hers, &p, device("p_a", "apk_a"), signed_by(&other, &p)), "doesn't match").await;
    // An approver key pinned in another fleet, or for another person.
    let p = plain("e2e-hers", "p_a", "n3");
    refused(&hers, sealed(&hers, &p, device("p_a", "apk_elsewhere"), signed_by(&phone, &p)), "another fleet").await;
    refused(&hers, sealed(&hers, &p, device("p_a", "apk_b"), signed_by(&phone, &p)), "someone other").await;
    // A key the sign-in service never pinned.
    refused(&hers, sealed(&hers, &p, device("p_a", "apk_none"), signed_by(&phone, &p)), "isn't pinned").await;
    // The device's person and the put's signer differ.
    let p = plain("e2e-hers", "p_b", "n4");
    refused(&hers, sealed(&hers, &p, device("p_a", "apk_a"), signed_by(&phone, &p)), "another signer").await;
    // A node's signature (no device) naming a person.
    let p = plain("e2e-hers", "p_a", "n5");
    let mut d = sealed(&hers, &p, device("p_a", "apk_a"), signed_by(&phone, &p));
    let signed =
        SignedPut { body: serde_json::to_string(&p).unwrap(), sig: signed_by(&phone, &p), device: None, passkey: None };
    d.sealed = crate::pq::seal_nested(
        &hers.identity.to_public().to_string(),
        &hers.pq_public_key,
        &serde_json::to_vec(&signed).unwrap(),
    )
    .unwrap();
    refused(&hers, d, "a node's signature can't put a secret as a person").await;

    // Her phone on someone else's machine, a machine nobody owns, and one whose owner can't be checked now.
    let his = node_at(homes[1].path(), "e2e-his", &issuer, &[]);
    let p = plain("e2e-his", "p_a", "n6");
    refused(&his, sealed(&his, &p, device("p_a", "apk_a"), signed_by(&phone, &p)), "p_b's").await;
    let nobodys = node_at(homes[2].path(), "e2e-nobodys", &issuer, &[]);
    let p = plain("e2e-nobodys", "p_a", "n7");
    refused(&nobodys, sealed(&nobodys, &p, device("p_a", "apk_a"), signed_by(&phone, &p)), "no owner").await;
    let down = node_at(homes[3].path(), "e2e-down", &issuer, &[]);
    let p = plain("e2e-down", "p_a", "n8");
    refused(&down, sealed(&down, &p, device("p_a", "apk_a"), signed_by(&phone, &p)), "can't be checked").await;
    assert!(
        metas(homes[1].path()).is_empty() && metas(homes[2].path()).is_empty() && metas(homes[3].path()).is_empty()
    );

    // Someone else's machine that lists her in identity: put_secrets_from takes it.
    let listed = node_at(homes[4].path(), "e2e-listed", &issuer, &["p_a"]);
    let p = plain("e2e-listed", "p_a", "n9");
    let r = deliver(&listed, sealed(&listed, &p, device("p_a", "apk_a"), signed_by(&phone, &p))).await;
    assert!(r.ok, "{:?}", r.error);
}

/// A put from the sign-in service's form, signed with her passkey through WebAuthn (sc-10117 option C): opened,
/// checked against the passkey's key as the sign-in service serves it at that moment, and stored only for her own
/// machine; a passkey removed before the put arrives, a relayed person who isn't the passkey's, or a put carrying both
/// a device's and a passkey's signature, refused.
#[tokio::test]
async fn a_put_signed_with_a_passkey_is_checked_against_the_sign_in_services_key() {
    crate::test_watchdog::watch();
    use super::passkey::tests::{Authenticator, client_data, rp_of};
    const PK: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let a = Authenticator::p256();
    let passkeys = Arc::new(std::sync::Mutex::new(vec![]));
    let owners = HashMap::from([("e2e-pk-hers", Some("p_a")), ("e2e-pk-his", Some("p_b"))]);
    let issuer = sign_in_with(owners, vec![], passkeys.clone(), Vouches::default()).await;
    let mut key = a.key(TENANT, "p_a", PK);
    key.rp_id = rp_of(&issuer);
    passkeys.lock().unwrap().push(key);
    let homes: Vec<_> = (0..2).map(|_| tempfile::tempdir().unwrap()).collect();
    let hers = node_at(homes[0].path(), "e2e-pk-hers", &issuer, &[]);

    let by_passkey = |node: &Node, p: &SecretPlain, person: &str| {
        let body = serde_json::to_string(p).unwrap();
        let pk = a.assert(person, PK, client_data(body.as_bytes(), &issuer), &rp_of(&issuer), 0x05);
        let signed = SignedPut { body, sig: String::new(), device: None, passkey: Some(pk) };
        let sealed = crate::pq::seal_nested(
            &node.identity.to_public().to_string(),
            &node.pq_public_key,
            &serde_json::to_vec(&signed).unwrap(),
        )
        .unwrap();
        (SecretDeliver { name: p.name.clone(), action: p.action, sealed, by: p.signer.clone() }, signed)
    };

    let p = plain("e2e-pk-hers", "p_a", "k1");
    let (d, _) = by_passkey(&hers, &p, "p_a");
    let r = deliver(&hers, d).await;
    assert!(r.ok, "{:?}", r.error);
    assert_eq!(metas(homes[0].path())["openai"].by, "person:p_a");

    let refused = |node: &Arc<Node>, d: SecretDeliver, why: &'static str| {
        let node = node.clone();
        async move {
            let r = deliver(&node, d).await;
            let e = r.error.unwrap_or_default();
            assert!(!r.ok && e.contains(why), "expected {why:?}, got {e:?}");
        }
    };
    // Relayed as someone other than the person who signed.
    let p = plain("e2e-pk-hers", "p_a", "k2");
    let (mut d, _) = by_passkey(&hers, &p, "p_a");
    d.by = l::person_signer("p_b");
    refused(&hers, d, "came from").await;
    // The passkey's person and the put's signer differ.
    let (d, _) = by_passkey(&hers, &plain("e2e-pk-hers", "p_b", "k3"), "p_a");
    refused(&hers, d, "another signer").await;
    // A device's signature beside the passkey's.
    let p = plain("e2e-pk-hers", "p_a", "k4");
    let (mut d, mut signed) = by_passkey(&hers, &p, "p_a");
    signed.device = Some(device("p_a", "apk_a"));
    d.sealed = crate::pq::seal_nested(
        &hers.identity.to_public().to_string(),
        &hers.pq_public_key,
        &serde_json::to_vec(&signed).unwrap(),
    )
    .unwrap();
    refused(&hers, d, "not both").await;
    // Her machine? Not his.
    let his = node_at(homes[1].path(), "e2e-pk-his", &issuer, &[]);
    let (d, _) = by_passkey(&his, &plain("e2e-pk-his", "p_a", "k5"), "p_a");
    refused(&his, d, "p_b's").await;
    // Removed at the sign-in service after she signed and before it arrived: refused at once.
    let p = plain("e2e-pk-hers", "p_a", "k6");
    let (d, _) = by_passkey(&hers, &p, "p_a");
    passkeys.lock().unwrap().clear();
    refused(&hers, d, "isn't one").await;
}

/// A person's say sealed to the node by their phone, as the app seals it (sc-10486): opened and checked by
/// `sealed_say::open` against the stand-in sign-in service, which pins the phone's key and names each node's owner.
mod sealed_say {
    use super::*;
    use fleetlayer_protocol::link::{SayPlain, SaySpeaker, SignedSay};

    fn say(node: &str, session: &str, id: &str, person: &str, text: &str) -> SayPlain {
        SayPlain {
            kind: SayPlain::KIND.into(),
            node: node.into(),
            session: session.into(),
            id: id.into(),
            person: person.into(),
            via: "the Fleetlayer app".into(),
            at: now_ms(),
            text: text.into(),
            images: vec![],
            files: vec![],
            chosen: None,
        }
    }

    /// Sealed to `to`'s two keys, signed by `phone` under the say domain, as from `device`.
    fn sealed_to(to: &Node, p: &SayPlain, phone: &Phone, device: DeviceSigner) -> String {
        let body = serde_json::to_string(p).unwrap();
        let sig = phone.sign(&l::device_say_message(body.as_bytes()));
        let signed = SignedSay { body, sig, device: Some(device), node: None, signed_with: None };
        let bytes = serde_json::to_vec(&signed).unwrap();
        crate::pq::seal_nested(&to.identity.to_public().to_string(), &to.pq_public_key, &bytes).unwrap()
    }

    /// [`sealed_to`], marked as signed with `signed_with`.
    fn sealed_marked(
        to: &Node,
        p: &SayPlain,
        phone: &Phone,
        device: DeviceSigner,
        signed_with: Option<&str>,
    ) -> String {
        let body = serde_json::to_string(p).unwrap();
        let sig = phone.sign(&l::device_say_message(body.as_bytes()));
        let signed =
            SignedSay { body, sig, device: Some(device), node: None, signed_with: signed_with.map(Into::into) };
        let bytes = serde_json::to_vec(&signed).unwrap();
        crate::pq::seal_nested(&to.identity.to_public().to_string(), &to.pq_public_key, &bytes).unwrap()
    }

    /// The vouch `approver` signs for `messages` as approver key `kid` of `person`, at the sign-in service `issuer`.
    fn vouch(issuer: &str, kid: &str, person: &str, approver: &Phone, messages: &Phone) -> (String, String) {
        use fleetlayer_protocol::messages_key::{self as mk, MessagesKeyAdd};
        let add = MessagesKeyAdd {
            v: 1,
            issuer: issuer.into(),
            tenant: TENANT.into(),
            person: person.into(),
            approver_key: kid.into(),
            messages_key: messages.public(),
            at: now_ms(),
        };
        let body = serde_json::to_vec(&add).unwrap();
        let sig = approver.sign(&mk::message(&body));
        (base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&body), sig)
    }

    /// A say signed with the phone's messages key (sc-10486 stage 3): taken only through the vouch its approver key
    /// signed, which the node checks itself against the pinned approver key; with the same checks of what's inside
    /// (taken once, for this session); and never when the say is marked with the other key, or the vouch is someone
    /// else's, signed by another key, or missing.
    #[tokio::test]
    async fn a_say_signed_with_the_phones_messages_key_counts_only_through_its_vouch() {
        crate::test_watchdog::watch();
        let (approver, messages, stranger) = (Phone::new(), Phone::new(), Phone::new());
        let owners = HashMap::from([("e2e-mk-hers", Some("p_a"))]);
        let keys = vec![("apk_a", TENANT, "p_a", approver.public()), ("apk_b", TENANT, "p_b", stranger.public())];
        let vouches = Vouches::default();
        let issuer = sign_in_with(owners, keys, Arc::new(std::sync::Mutex::new(vec![])), vouches.clone()).await;
        let home = tempfile::tempdir().unwrap();
        let hers = node_at(home.path(), "e2e-mk-hers", &issuer, &[]);
        let mut n = 0;
        let mut next = |p_signed: &Phone, marked: Option<&str>| {
            n += 1;
            let id = format!("m-{n}");
            let p = say("e2e-mk-hers", "sid-1", &id, "p_a", "hello");
            (sealed_marked(&hers, &p, p_signed, device("p_a", "apk_a"), marked), format!("person:ann/{id}"))
        };
        let open = |sealed: String, id: String| {
            let node = hers.clone();
            async move { crate::sealed_say::open(&node, "sid-1", Some(&id), &sealed, None).await }
        };
        let m = Some(SignedSay::MESSAGES);

        // No vouch at the sign-in service yet: refused.
        let (s, id) = next(&messages, m);
        let e = open(s, id).await.unwrap_err();
        assert!(e.message.contains("messages key isn't set"), "{}", e.message);

        // Vouched for by her approver key: taken, once.
        vouches.lock().unwrap().insert("apk_a".into(), vouch(&issuer, "apk_a", "p_a", &approver, &messages));
        let (s, id) = next(&messages, m);
        let o = open(s.clone(), id.clone()).await.unwrap();
        assert_eq!((o.text.as_str(), o.signed), ("hello", true));
        let e = open(s, id).await.unwrap_err();
        assert!(e.message.contains("taken already"), "{}", e.message);

        // The mark isn't signed, so flipping it only fails: the approver key's say marked messages, and the messages
        // key's say unmarked.
        let (s, id) = next(&approver, m);
        let e = open(s, id).await.unwrap_err();
        assert!(e.message.contains("doesn't match its messages key"), "{}", e.message);
        let (s, id) = next(&messages, None);
        let e = open(s, id).await.unwrap_err();
        assert!(e.message.contains("doesn't match"), "{}", e.message);
        let (s, id) = next(&messages, Some("read"));
        let e = open(s, id).await.unwrap_err();
        assert!(e.message.contains("doesn't know"), "{}", e.message);

        // A vouch the sign-in service made up (signed by another key), another person's, or for another approver key.
        vouches.lock().unwrap().insert("apk_a".into(), vouch(&issuer, "apk_a", "p_a", &stranger, &messages));
        let (s, id) = next(&messages, m);
        let e = open(s, id).await.unwrap_err();
        assert!(e.message.contains("wasn't vouched for by the phone's approver key"), "{}", e.message);
        vouches.lock().unwrap().insert("apk_a".into(), vouch(&issuer, "apk_a", "p_b", &approver, &messages));
        let (s, id) = next(&messages, m);
        let e = open(s, id).await.unwrap_err();
        assert!(e.message.contains("someone else's"), "{}", e.message);
        vouches.lock().unwrap().insert("apk_a".into(), vouch(&issuer, "apk_b", "p_a", &approver, &messages));
        let (s, id) = next(&messages, m);
        let e = open(s, id).await.unwrap_err();
        assert!(e.message.contains("another phone"), "{}", e.message);
        vouches
            .lock()
            .unwrap()
            .insert("apk_a".into(), vouch("https://elsewhere", "apk_a", "p_a", &approver, &messages));
        let (s, id) = next(&messages, m);
        let e = open(s, id).await.unwrap_err();
        assert!(e.message.contains("another sign-in service"), "{}", e.message);
        // Its own approver key as its messages key.
        vouches.lock().unwrap().insert("apk_a".into(), vouch(&issuer, "apk_a", "p_a", &approver, &approver));
        let (s, id) = next(&approver, m);
        let e = open(s, id).await.unwrap_err();
        assert!(e.message.contains("is its approver key"), "{}", e.message);
    }

    #[tokio::test]
    async fn a_phones_sealed_say_is_typed_only_when_everything_holds() {
        crate::test_watchdog::watch();
        let (phone, other_phone) = (Phone::new(), Phone::new());
        let owners = HashMap::from([("e2e-say-hers", Some("p_a")), ("e2e-say-team", None)]);
        let keys = vec![("apk_a", TENANT, "p_a", phone.public()), ("apk_b", TENANT, "p_b", other_phone.public())];
        let issuer = sign_in(owners, keys).await;
        let homes: Vec<_> = (0..2).map(|_| tempfile::tempdir().unwrap()).collect();
        let hers = node_at(homes[0].path(), "e2e-say-hers", &issuer, &[]);
        let team = node_at(homes[1].path(), "e2e-say-team", &issuer, &[]);
        let told = SaySpeaker { person: "person:ann".into(), name: "Ann".into(), via: "x".into(), id: "p_a".into() };
        let open = |node: &Arc<Node>, sealed: String| {
            let (node, told) = (node.clone(), told.clone());
            async move { crate::sealed_say::open(&node, "sid-1", Some("person:ann/m-1"), &sealed, Some(&told)).await }
        };

        // On her own machine: typed as she wrote it, once.
        let p = say("e2e-say-hers", "sid-1", "m-1", "p_a", "hello");
        let s = sealed_to(&hers, &p, &phone, device("p_a", "apk_a"));
        let o = open(&hers, s.clone()).await.unwrap();
        assert_eq!((o.text.as_str(), o.speaker, o.signed), ("hello", None, true));
        let e = open(&hers, s).await.unwrap_err();
        assert!(e.message.contains("taken already"), "{}", e.message);

        // On a machine she doesn't own: this node names her, with the plane's name for her.
        let p = say("e2e-say-team", "sid-1", "m-1", "p_a", "hello");
        let o = open(&team, sealed_to(&team, &p, &phone, device("p_a", "apk_a"))).await.unwrap();
        assert_eq!(o.text, "From Ann (the Fleetlayer app): hello");
        assert_eq!(o.speaker.unwrap().id, "p_a");

        // Refused: sealed to another node's keys, signed by another phone, a device of someone else claiming to be
        // her, a key the sign-in service never pinned, for another session.
        let p = say("e2e-say-hers", "sid-1", "m-1", "p_a", "hello");
        let e = open(&hers, sealed_to(&team, &p, &phone, device("p_a", "apk_a"))).await.unwrap_err();
        assert!(e.message.contains("doesn't open"), "{}", e.message);
        let e = open(&hers, sealed_to(&hers, &p, &other_phone, device("p_a", "apk_a"))).await.unwrap_err();
        assert!(e.message.contains("doesn't match"), "{}", e.message);
        let e = open(&hers, sealed_to(&hers, &p, &other_phone, device("p_b", "apk_b"))).await.unwrap_err();
        assert!(e.message.contains("another person"), "{}", e.message);
        let e = open(&hers, sealed_to(&hers, &p, &phone, device("p_a", "apk_gone"))).await.unwrap_err();
        assert!(!e.message.is_empty());
        let p = say("e2e-say-hers", "sid-2", "m-1", "p_a", "hello");
        let e = open(&hers, sealed_to(&hers, &p, &phone, device("p_a", "apk_a"))).await.unwrap_err();
        assert!(e.message.contains("another session"), "{}", e.message);
    }

    /// A person's answer sealed by their phone (sc-12477): opened by `sealed_say::open_answer` only as the answer to
    /// the question it was sealed for (form, version, question and session, the node building its ID), with the same
    /// chosen options the plane passes on, and of the answer kind; a copy sent again opens again (the plugin answers it
    /// as answered already); a say can't pass for an answer, nor an answer for a say.
    #[tokio::test]
    async fn a_phones_sealed_answer_opens_only_for_its_question_and_choice() {
        crate::test_watchdog::watch();
        let phone = Phone::new();
        let owners = HashMap::from([("e2e-answer-hers", Some("p_a"))]);
        let issuer = sign_in(owners, vec![("apk_a", TENANT, "p_a", phone.public())]).await;
        let home = tempfile::tempdir().unwrap();
        let hers = node_at(home.path(), "e2e-answer-hers", &issuer, &[]);
        let answer = |form: &str, version: u32, question: usize, chosen: Vec<u32>, text: &str| {
            let id = fleetlayer_protocol::sealed_say::answer_id(form, version, question);
            let mut p = say("e2e-answer-hers", "sid-1", &id, "p_a", text);
            p.kind = SayPlain::ANSWER_KIND.into();
            p.chosen = Some(chosen);
            sealed_to(&hers, &p, &phone, device("p_a", "apk_a"))
        };
        let open = |sealed: String, version: u32, question: usize, chosen: Vec<u32>| {
            let node = hers.clone();
            async move {
                crate::sealed_say::open_answer(
                    &node,
                    "sid-1",
                    "f-deploy",
                    version,
                    question,
                    &chosen,
                    Some("p_a"),
                    &sealed,
                )
                .await
            }
        };

        // The words, for the question and the choice they were sealed with; again for a retry.
        let s = answer("f-deploy", 2, 0, vec![1], "No, the migration isn't ready");
        assert_eq!(open(s.clone(), 2, 0, vec![1]).await.unwrap().as_deref(), Some("No, the migration isn't ready"));
        assert!(open(s.clone(), 2, 0, vec![1]).await.is_ok(), "a retry isn't refused");
        // A choice and no words: nothing to type, the choice still bound.
        assert_eq!(open(answer("f-deploy", 2, 1, vec![0], ""), 2, 1, vec![0]).await.unwrap(), None);

        // The plane flips the choice, moves the words to another question or version, or to another form.
        let e = open(s.clone(), 2, 0, vec![0]).await.unwrap_err();
        assert!(e.message.contains("options chosen"), "{}", e.message);
        let e = open(s.clone(), 2, 1, vec![1]).await.unwrap_err();
        assert!(e.message.contains("another message") || e.message.contains("another question"), "{}", e.message);
        let e = open(s, 3, 0, vec![1]).await.unwrap_err();
        assert!(e.message.contains("another message") || e.message.contains("another question"), "{}", e.message);
        let e = open(answer("f-other", 2, 0, vec![1], "no"), 2, 0, vec![1]).await.unwrap_err();
        assert!(e.message.contains("another message") || e.message.contains("another question"), "{}", e.message);

        // The plane says someone else answered (or no one): the signer settles who said it.
        let s = answer("f-deploy", 2, 0, vec![1], "not yet");
        for who in [Some("p_b"), None] {
            let e = crate::sealed_say::open_answer(&hers, "sid-1", "f-deploy", 2, 0, &[1], who, &s).await.unwrap_err();
            assert!(e.message.contains("another person"), "{}", e.message);
        }

        // A say isn't an answer, and an answer isn't a say.
        let id = fleetlayer_protocol::sealed_say::answer_id("f-deploy", 2, 0);
        let as_say =
            sealed_to(&hers, &say("e2e-answer-hers", "sid-1", &id, "p_a", "yes"), &phone, device("p_a", "apk_a"));
        let e = open(as_say, 2, 0, vec![]).await.unwrap_err();
        assert!(e.message.contains("not a person's answer"), "{}", e.message);
        let e = crate::sealed_say::open(&hers, "sid-1", Some(&id), &answer("f-deploy", 2, 0, vec![], "x"), None)
            .await
            .unwrap_err();
        assert!(e.message.contains("not a person's message"), "{}", e.message);
    }

    /// Sealed to `to`'s two keys, signed by `key` under the node say domain, as vouched for by `signer`.
    fn vouched(to: &Node, p: &SayPlain, key: &fleetlayer_secrets::workload::NodeKey, signer: &str) -> String {
        let body = serde_json::to_string(p).unwrap();
        let signed = SignedSay {
            sig: key.sign_say(body.as_bytes()),
            body,
            device: None,
            node: Some(signer.into()),
            signed_with: None,
        };
        let bytes = serde_json::to_vec(&signed).unwrap();
        crate::pq::seal_nested(&to.identity.to_public().to_string(), &to.pq_public_key, &bytes).unwrap()
    }

    /// A say a node vouches for (the dashboard's, sealing for the person signed in there): taken with that node's own
    /// key from a node owned alike; refused with another key, from a node not anchored at the sign-in service, and on a
    /// person's node for someone else (sc-10486 stage 2).
    #[tokio::test]
    async fn a_say_a_node_vouches_for_is_checked_too() {
        crate::test_watchdog::watch();
        let owners = HashMap::from([("e2e-vouch-hers", Some("p_a")), ("e2e-vouch-team", None)]);
        let issuer = sign_in(owners, vec![]).await;
        let homes: Vec<_> = (0..2).map(|_| tempfile::tempdir().unwrap()).collect();
        let hers = node_at(homes[0].path(), "e2e-vouch-hers", &issuer, &[]);
        let team = node_at(homes[1].path(), "e2e-vouch-team", &issuer, &[]);
        let key_of =
            |n: &Node| fleetlayer_secrets::workload::NodeKey::load_or_create(&crate::openbao::key_path(n)).unwrap();
        let told = SaySpeaker { person: "person:ann".into(), name: "Ann".into(), via: "x".into(), id: "p_a".into() };
        let open = |node: &Arc<Node>, sealed: String| {
            let (node, told) = (node.clone(), told.clone());
            async move { crate::sealed_say::open(&node, "sid-1", Some("person:ann/m-1"), &sealed, Some(&told)).await }
        };

        // Its own dashboard, on a node nobody owns: taken, and she's named.
        let p = say("e2e-vouch-team", "sid-1", "m-1", "p_a", "hello");
        let o = open(&team, vouched(&team, &p, &key_of(&team), "e2e-vouch-team")).await.unwrap();
        assert_eq!((o.text.as_str(), o.signed), ("From Ann (the Fleetlayer app): hello", true));
        assert_eq!(o.speaker.unwrap().person, "person:p_a", "who said it comes from what was signed");

        // Another key in its name; a node the sign-in service has no anchor for.
        let p = say("e2e-vouch-team", "sid-1", "m-2", "p_a", "hello");
        let open2 = |node: &Arc<Node>, sealed: String| {
            let (node, told) = (node.clone(), told.clone());
            async move { crate::sealed_say::open(&node, "sid-1", Some("person:ann/m-2"), &sealed, Some(&told)).await }
        };
        let forged = fleetlayer_secrets::workload::NodeKey::from_seed([7; 32]);
        let e = open2(&team, vouched(&team, &p, &forged, "e2e-vouch-team")).await.unwrap_err();
        assert!(e.message.contains("doesn't match"), "{}", e.message);
        let e = open2(&team, vouched(&team, &p, &forged, "e2e-vouch-web")).await.unwrap_err();
        assert!(e.message.contains("isn't anchored"), "{}", e.message);

        // Her node, vouching for someone else on itself: on a person's node, only for her.
        let p = say("e2e-vouch-hers", "sid-1", "m-1", "p_b", "hello");
        let e = open(&hers, vouched(&hers, &p, &key_of(&hers), "e2e-vouch-hers")).await.unwrap_err();
        assert!(e.message.contains("may not speak for p_b"), "{}", e.message);
    }
}
