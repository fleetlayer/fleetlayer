//! Phones' messages keys (sc-10486 stage 3): vouched for by the phone's approver key, kept by it, served with the vouch
//! for nodes to check, never where an approver key is asked for, and gone with the approver key.

use super::*;
use fleetlayer_protocol::messages_key::{self as mk, MessagesKeyAdd};
use openssl::{ec, hash::MessageDigest, nid::Nid, pkey::PKey, sign::Signer};

/// A P-256 key in a phone: its approver key or its messages key.
struct Key {
    key: PKey<openssl::pkey::Private>,
    public: String,
}

impl Key {
    fn new() -> Key {
        let group = ec::EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap();
        let k = ec::EcKey::generate(&group).unwrap();
        let mut ctx = openssl::bn::BigNumContext::new().unwrap();
        let public = k.public_key().to_bytes(&group, ec::PointConversionForm::UNCOMPRESSED, &mut ctx).unwrap();
        Key { key: PKey::from_ec_key(k).unwrap(), public: base64::engine::general_purpose::STANDARD.encode(public) }
    }

    /// The vouch as the phone posts it: `a` as JSON bytes, signed by this key under the messages-key domain.
    fn vouch(&self, a: &MessagesKeyAdd) -> String {
        let body = serde_json::to_vec(a).unwrap();
        let mut s = Signer::new(MessageDigest::sha256(), &self.key).unwrap();
        s.update(&mk::message(&body)).unwrap();
        json!({"body": B64.encode(&body), "sig": B64.encode(s.sign_to_vec().unwrap())}).to_string()
    }
}

#[tokio::test]
async fn a_messages_key_is_kept_only_when_its_approver_key_vouched_for_it_and_served_with_that_vouch() {
    let dir = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let mut app = app(dir.path(), &control);
    Arc::get_mut(&mut app).unwrap().workload = Some(crate::workload::Workload::open(dir.path(), vec![]).unwrap());
    let w = app.workload.as_ref().unwrap();
    let (approver, messages, stranger) = (Key::new(), Key::new(), Key::new());
    w.pin_approver("key1", "t_acme", "p_a", &approver.public).await.unwrap();
    w.pin_approver("key_removed", "t_acme", "p_a", &approver.public).await.unwrap();
    let issuer = app.settings.issuer.clone();
    let add = |key: &str, at: i64| MessagesKeyAdd {
        v: 1,
        issuer: issuer.clone(),
        tenant: "t_acme".into(),
        person: "p_a".into(),
        approver_key: "key1".into(),
        messages_key: key.into(),
        at,
    };
    let post = |body: String| {
        let app = app.clone();
        async move { call(&app, "POST", "/workload/messages_keys", None, Some(Body::from(body)), "application/json").await }
    };
    let now = crate::store::now_ms();

    let r = call(&app, "GET", "/workload/messages_keys/key1", None, None, "").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.text);

    // Signed by another key, for another fleet's sign-in, too old, under a removed approver key, its own approver key
    // as the messages key, a messages key that isn't a point on the curve: refused.
    let off_curve = base64::engine::general_purpose::STANDARD.encode([&[4u8][..], &[7u8; 64]].concat());
    for (body, why) in [
        (stranger.vouch(&add(&messages.public, now)), "wasn't signed"),
        (
            approver.vouch(&MessagesKeyAdd { issuer: "https://other.example".into(), ..add(&messages.public, now) }),
            "another fleet",
        ),
        (approver.vouch(&add(&messages.public, now - 11 * 60_000)), "too old"),
        (
            approver.vouch(&MessagesKeyAdd { approver_key: "key_removed".into(), ..add(&messages.public, now) }),
            "isn't one",
        ),
        (approver.vouch(&add(&approver.public, now)), "of its own"),
        (approver.vouch(&add(&off_curve, now)), "of its own"),
    ] {
        let r = post(body).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{why}: {}", r.text);
        assert!(r.text.contains(why), "{why}: {}", r.text);
    }

    // Vouched for by its approver key: kept, told on her security channel, and served with the vouch as it was sent.
    let first = approver.vouch(&add(&messages.public, now));
    let r = post(first.clone()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let r = call(&app, "GET", "/workload/messages_keys/key1", None, None, "").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let sent: Value = serde_json::from_str(&first).unwrap();
    assert_eq!((&r.body["body"], &r.body["sig"]), (&sent["body"], &sent["sig"]));
    assert_eq!(
        (r.body["messagesKey"].as_str(), r.body["person"].as_str()),
        (Some(messages.public.as_str()), Some("p_a"))
    );
    // Never where an approver key is asked for.
    let r = call(&app, "GET", "/workload/approver_keys/key1", None, None, "").await;
    assert_eq!(r.body["signKey"].as_str(), Some(approver.public.as_str()));
    assert!(!r.text.contains(&messages.public), "{}", r.text);

    // Taken once: the same vouch again, or an older one, is refused; a newer one with a new key replaces it, told as new.
    assert_eq!(post(first).await.status, StatusCode::CONFLICT);
    let other = Key::new();
    let r = post(approver.vouch(&add(&other.public, now + 1))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let r = call(&app, "GET", "/workload/messages_keys/key1", None, None, "").await;
    assert_eq!(r.body["messagesKey"].as_str(), Some(other.public.as_str()));
    let events = seen.lock().unwrap().events.clone();
    let set: Vec<_> = events.iter().filter(|e| e.starts_with("detail:messages_key_set")).collect();
    assert_eq!(set.len(), 2, "{events:?}");
    assert!(set[1].contains("a new messages key") && set[1].contains("key1"), "{set:?}");

    // Gone with its approver key: once the control plane says that's removed, the messages key is dropped.
    w.messages_keys.keep_for_test("key_removed", "t_acme", "p_a").await;
    let r = call(&app, "GET", "/workload/messages_keys/key_removed", None, None, "").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.text);
    assert!(!w.messages_keys.has("key_removed").await);
}
