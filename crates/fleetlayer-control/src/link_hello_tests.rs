//! A link's hello: online only once it's welcomed, and keys pinned only by a link whose token is the node's (sc-10329).

use super::*;

/// A link counts as online only once its hello is welcomed (sc-10329): a node whose hello is refused for a new
/// sign key isn't shown online on its last welcomed version, the fleet view says why, and after a join re-pins
/// the key it's online again.
#[tokio::test]
async fn a_link_is_online_only_once_its_hello_is_welcomed() {
    use fleetlayer_secrets::workload::NodeKey;
    const KEY: &str = "age1qyqszqgpqyqszqgpqyqszqgpqyqszqgpqyqszqgpqyqszqgpqyqsx6jc8m";
    let db = crate::db::open_memory().await.unwrap();
    let t = crate::db::DEFAULT_TENANT;
    let old_token = crate::db::enrol(&db, t, "build").await.unwrap();
    let app = Arc::new(App {
        db,
        links: Default::default(),
        hook_limits: Default::default(),
        admin_token_hash: Default::default(),
        streams: Default::default(),
        authz: Default::default(),
        audit: crate::audit::Audit::new(None),
    });
    let (a_tx, _a_rx) = tokio::sync::mpsc::channel(16);
    let (_b_tx, b_rx) = tokio::sync::mpsc::channel::<String>(16);
    let node = Arc::new(FromNode { app: app.clone(), tenant: t.into(), node: "build".into(), conn: 5 });
    let (peer, _) = fleetlayer_plugin::connect_frames(b_rx, a_tx, node.clone());
    app.links.unwelcomed.lock().unwrap().insert(5);
    app.links.set_link_token(5, crate::db::hash(&old_token));
    app.links.nodes.lock().await.insert((t.into(), "build".into()), NodeConn { peer: peer.clone(), conn: 5 });
    assert!(app.links.online(t).await.is_empty(), "linked, no hello yet");
    let hello = |key: String| {
        json!({"protocol": 1, "version": "0.4.29", "machine": "m", "user": "u", "publicKey": KEY,
               "pqPublicKey": "age1pq1x", "signKey": key})
    };
    let (old, new) = (NodeKey::from_seed([1; 32]).public(), NodeKey::from_seed([2; 32]).public());
    node.request(&peer, l::method::HELLO, hello(old)).await.unwrap();
    assert_eq!(app.links.online(t).await, ["build"]);
    // The machine comes back with a new sign key: refused, not online, and the fleet says why.
    let e = node.request(&peer, l::method::HELLO, hello(new.clone())).await.unwrap_err();
    assert!(e.message.contains("sign key"), "{}", e.message);
    assert!(app.links.online(t).await.is_empty(), "a refused hello isn't online");
    let fleet = crate::api::fleet_with(&app, t, false).await.unwrap();
    let n = &fleet["nodes"][0];
    assert_eq!(n["online"], false);
    assert!(n["linkRefused"]["reason"].as_str().unwrap().contains("sign key"), "{n:#}");
    // A join re-pins it (with the same node key, as a resumed machine keeps).
    let join =
        crate::node_tokens::join_token(&app.db, t, "build", crate::node_tokens::JOIN_MIN_MS, "op").await.unwrap();
    let joined = crate::node_tokens::redeem(&app.db, &join, KEY, "1.2.3.4").await.unwrap().expect("joined");
    // A link still on the old token can't pin a key in the meantime (the join closes it, too).
    let intruder = NodeKey::from_seed([3; 32]).public();
    let e = node.request(&peer, l::method::HELLO, hello(intruder)).await.unwrap_err();
    assert!(e.message.contains("no longer the node's"), "{}", e.message);
    assert!(crate::db::node_sign_key(&app.db, t, "build").await.unwrap().is_none(), "nothing pinned");
    // The node's link with its new token pins its new sign key.
    app.links.set_link_token(5, crate::db::hash(&joined.token));
    node.request(&peer, l::method::HELLO, hello(new)).await.unwrap();
    assert_eq!(app.links.online(t).await, ["build"]);
    assert!(app.links.link_refused(t, "build").is_none(), "welcomed: the refusal is forgotten");
}
