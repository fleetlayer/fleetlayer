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
    let (hello_tx, hello_rx) = tokio::sync::watch::channel(None::<bool>);
    let node = Arc::new(FromNode {
        app: app.clone(),
        tenant: t.into(),
        node: "build".into(),
        conn: 5,
        kicked: Default::default(),
        hello: hello_tx,
        peer: Default::default(),
        challenge: Default::default(),
        ignored: Default::default(),
    });
    let (peer, _) = fleetlayer_plugin::connect_frames(b_rx, a_tx, node.clone());
    let _ = node.peer.set(peer.clone());
    app.links.unwelcomed.lock().unwrap().insert(5);
    app.links.set_link_token(5, crate::db::hash(&old_token));
    assert!(app.links.online(t).await.is_empty(), "linked, no hello yet");
    // Nothing but its hello and pings before its hello is welcomed (sc-10343).
    let e = node.request(&peer, l::method::SESSIONS, json!({"sessions": []})).await.unwrap_err();
    assert!(e.message.contains("before this link's hello was welcomed"), "{}", e.message);
    node.request(&peer, ext::method::PING, json!({})).await.unwrap();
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
    assert_eq!(*hello_rx.borrow(), Some(false), "a refused hello closes its link");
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

/// A test app and one link of node "build" on connection `conn`, not yet welcomed; the node's token.
async fn link_of_build(conn: u64) -> (Arc<App>, Arc<FromNode>, Peer, String) {
    let db = crate::db::open_memory().await.unwrap();
    let t = crate::db::DEFAULT_TENANT;
    let token = crate::db::enrol(&db, t, "build").await.unwrap();
    let app = Arc::new(App {
        db,
        links: Default::default(),
        hook_limits: Default::default(),
        admin_token_hash: Default::default(),
        streams: Default::default(),
        authz: Default::default(),
        audit: crate::audit::Audit::new(None),
    });
    let node = another_link(&app, conn, &token);
    let peer = node.peer.get().unwrap().clone();
    (app, node, peer, token)
}

/// Another link of node "build", as `run` sets one up (before its hello).
fn another_link(app: &Arc<App>, conn: u64, token: &str) -> Arc<FromNode> {
    let (a_tx, a_rx) = tokio::sync::mpsc::channel(16);
    let (_b_tx, b_rx) = tokio::sync::mpsc::channel::<String>(16);
    std::mem::forget((a_rx, _b_tx));
    let node = Arc::new(FromNode {
        app: app.clone(),
        tenant: crate::db::DEFAULT_TENANT.into(),
        node: "build".into(),
        conn,
        kicked: Default::default(),
        hello: tokio::sync::watch::channel(None::<bool>).0,
        peer: Default::default(),
        challenge: Default::default(),
        ignored: Default::default(),
    });
    let (peer, _) = fleetlayer_plugin::connect_frames(b_rx, a_tx, node.clone());
    let _ = node.peer.set(peer);
    app.links.unwelcomed.lock().unwrap().insert(conn);
    app.links.set_link_token(conn, crate::db::hash(token));
    node
}

const X: &str = "age1qyqszqgpqyqszqgpqyqszqgpqyqszqgpqyqszqgpqyqszqgpqyqsx6jc8m";
const PQ: &str = "age1pq1x";

fn hello_with(key: &fleetlayer_secrets::workload::NodeKey, challenge: Option<&str>) -> Value {
    let mut h = json!({"protocol": 1, "version": "0.4.29", "machine": "m", "user": "u", "publicKey": X,
                       "pqPublicKey": PQ, "signKey": key.public()});
    if let Some(c) = challenge {
        h["signKeyProof"] = json!(key.sign_hello(c, X, PQ));
    }
    h
}

async fn challenge(node: &FromNode, peer: &Peer) -> String {
    let c = node.request(peer, l::method::CHALLENGE, json!({})).await.unwrap();
    c["challenge"].as_str().unwrap().to_string()
}

/// The age keys are public, so a hello proves the node only by signing its link's challenge with its sign key
/// (sc-10343). Once a node has proved it, a hello that replays its public keys without a proof is refused.
#[tokio::test]
async fn a_hello_proves_its_sign_key_once_the_node_has() {
    use fleetlayer_secrets::workload::NodeKey;
    let t = crate::db::DEFAULT_TENANT;
    let (app, node, peer, token) = link_of_build(1).await;
    let key = NodeKey::from_seed([1; 32]);
    // Before its first proof, a build that can't make one still links (it must, to update).
    node.request(&peer, l::method::HELLO, hello_with(&key, None)).await.unwrap();
    assert!(!crate::db::sign_key_proven(&app.db, t, "build").await.unwrap());
    // Its next link proves it, and pins that every later hello must.
    let node = another_link(&app, 2, &token);
    let peer = node.peer.get().unwrap().clone();
    let c = challenge(&node, &peer).await;
    node.request(&peer, l::method::HELLO, hello_with(&key, Some(&c))).await.unwrap();
    assert!(crate::db::sign_key_proven(&app.db, t, "build").await.unwrap());
    assert_eq!(app.links.peer_conn(t, "build").await.map(|(_, c)| c), Some(2), "routed to before its welcome");

    // Someone with the token replays the node's public keys, without a proof: refused, and nothing recorded, since the
    // node's live link was never theirs.
    let stranger = another_link(&app, 3, &token);
    let sp = stranger.peer.get().unwrap().clone();
    let e = stranger.request(&sp, l::method::HELLO, hello_with(&key, None)).await.unwrap_err();
    assert!(e.is_key_refusal() && e.message.contains("proves its sign key"), "{}", e.message);
    assert!(app.links.link_refused(t, "build").is_none());
    // A proof made with another key for the node's sign key, or one over another link's challenge: refused.
    let mut forged = hello_with(&NodeKey::from_seed([9; 32]), Some(&challenge(&stranger, &sp).await));
    forged["signKey"] = json!(key.public());
    let e = stranger.request(&sp, l::method::HELLO, forged).await.unwrap_err();
    assert!(e.message.contains("proof"), "{}", e.message);
    let _own = challenge(&stranger, &sp).await;
    let e = stranger.request(&sp, l::method::HELLO, hello_with(&key, Some(&c))).await.unwrap_err();
    assert!(e.message.contains("doesn't match"), "link 2's challenge isn't link 3's: {}", e.message);
    // A challenge serves one hello: the one just refused used it up.
    let e = stranger.request(&sp, l::method::HELLO, hello_with(&key, Some(&c))).await.unwrap_err();
    assert!(e.message.contains("ask for it first"), "{}", e.message);
    assert_eq!(app.links.peer_conn(t, "build").await.map(|(_, c)| c), Some(2), "the node's link stays");

    // Nor does an unwelcomed link's notification count as the node's.
    stranger.notification(&sp, l::method::SESSIONS, json!({"sessions": [{"id": "s1", "tab": "x"}]})).await;
    assert!(crate::db::node_sessions(&app.db, t, "build").await.unwrap().is_empty(), "nothing listed");

    // With the node away, a refusal is kept for the fleet view but marked as unproven.
    unlink(&app, (t.into(), "build".into()), 2).await;
    let e = stranger.request(&sp, l::method::HELLO, hello_with(&key, None)).await.unwrap_err();
    assert!(e.message.contains("proves its sign key"), "{}", e.message);
    let fleet = crate::api::fleet_with(&app, t, false).await.unwrap();
    assert_eq!(fleet["nodes"][0]["linkRefused"]["unproven"], true, "{:#}", fleet["nodes"][0]);
}

/// A first hello with a proof pins its sign key and the proof rule; a join forgets both, so a build that can't prove
/// (rolled back, or its key lost) links again after one (sc-10343).
#[tokio::test]
async fn a_join_forgets_that_the_node_proved_its_key() {
    use fleetlayer_secrets::workload::NodeKey;
    let t = crate::db::DEFAULT_TENANT;
    let (app, node, peer, _token) = link_of_build(1).await;
    let key = NodeKey::from_seed([1; 32]);
    let c = challenge(&node, &peer).await;
    node.request(&peer, l::method::HELLO, hello_with(&key, Some(&c))).await.unwrap();
    assert_eq!(crate::db::node_sign_key(&app.db, t, "build").await.unwrap(), Some(key.public()));
    assert!(crate::db::sign_key_proven(&app.db, t, "build").await.unwrap());
    let join =
        crate::node_tokens::join_token(&app.db, t, "build", crate::node_tokens::JOIN_MIN_MS, "op").await.unwrap();
    let joined = crate::node_tokens::redeem(&app.db, &join, X, "1.2.3.4").await.unwrap().expect("joined");
    assert!(!crate::db::sign_key_proven(&app.db, t, "build").await.unwrap());
    let node = another_link(&app, 2, &joined.token);
    let peer = node.peer.get().unwrap().clone();
    node.request(&peer, l::method::HELLO, hello_with(&NodeKey::from_seed([2; 32]), None)).await.unwrap();
}

/// A welcomed link that says hello again and is refused is routed to no more, and isn't online (sc-10343).
#[tokio::test]
async fn a_refused_second_hello_unroutes_its_link() {
    use fleetlayer_secrets::workload::NodeKey;
    let t = crate::db::DEFAULT_TENANT;
    let (app, node, peer, _token) = link_of_build(1).await;
    let key = NodeKey::from_seed([1; 32]);
    let c = challenge(&node, &peer).await;
    node.request(&peer, l::method::HELLO, hello_with(&key, Some(&c))).await.unwrap();
    assert_eq!(app.links.online(t).await, ["build"]);
    node.request(&peer, l::method::HELLO, hello_with(&key, None)).await.unwrap_err();
    assert!(app.links.peer_conn(t, "build").await.is_none(), "unrouted");
    assert!(app.links.online(t).await.is_empty());
    let e = node.request(&peer, l::method::FLEET, json!({})).await.unwrap_err();
    assert!(e.message.contains("before this link's hello was welcomed"), "{}", e.message);
}

/// Past `WAITING_LINKS` links waiting for their hello, the oldest makes way for a new one, so a copied token's idle
/// links can't keep the node itself out (sc-10343).
#[test]
fn the_oldest_waiting_link_makes_way() {
    let links = Links::default();
    let key = ("t".to_string(), "build".to_string());
    let kicks: Vec<_> = (1..=WAITING_LINKS as u64).map(|c| (c, Arc::new(tokio::sync::Notify::new()))).collect();
    links.kicks.lock().unwrap().insert(key, kicks.clone());
    links.unwelcomed.lock().unwrap().extend(2..=WAITING_LINKS as u64);
    // Link 1 is welcomed: only the others wait, under the cap.
    links.make_way("t", "build");
    let kicked = |c: usize| {
        let n = kicks[c - 1].1.clone();
        futures::FutureExt::now_or_never(n.notified()).is_some()
    };
    assert!((1..=WAITING_LINKS).all(|c| !kicked(c)), "room for one more");
    links.unwelcomed.lock().unwrap().insert(1);
    links.make_way("t", "build");
    assert!(kicked(1), "the oldest waiting link closes");
    assert!((2..=WAITING_LINKS).all(|c| !kicked(c)));
    // Link 1 closed and a fifth opened; link 2 asked for its challenge (on its way through its hello): it makes way last.
    {
        let mut all = links.kicks.lock().unwrap();
        let live = all.get_mut(&("t".to_string(), "build".to_string())).unwrap();
        live.retain(|(c, _)| *c != 1);
        live.push((5, Arc::new(tokio::sync::Notify::new())));
    }
    links.unwelcomed.lock().unwrap().extend([5]);
    links.challenged.lock().unwrap().insert(2);
    links.make_way("t", "build");
    assert!(kicked(3), "the oldest link that never asked for its challenge closes");
    assert!(!kicked(2));
}

/// A node refused at its hello isn't counted as linked on `/healthz`, is a warning there, and its refusal is published
/// on `access` once per reason (sc-10344).
#[tokio::test]
async fn a_refused_node_is_a_healthz_warning_and_an_access_event() {
    use fleetlayer_secrets::workload::NodeKey;
    let (app, node, peer, token) = link_of_build(1).await;
    let health = || async {
        let (_, axum::Json(v)) =
            crate::api::healthz(axum::extract::State(app.clone()), axum::extract::Query(Default::default()))
                .await
                .unwrap();
        v
    };
    let c = challenge(&node, &peer).await;
    node.request(&peer, l::method::HELLO, hello_with(&NodeKey::from_seed([1; 32]), Some(&c))).await.unwrap();
    assert_eq!(health().await["linkedNodes"], 1);
    // The node's link says hello again with another sign key: refused, not linked, a warning and an event.
    let c = challenge(&node, &peer).await;
    let key2 = NodeKey::from_seed([2; 32]);
    node.request(&peer, l::method::HELLO, hello_with(&key2, Some(&c))).await.unwrap_err();
    // Two new links the same way while the node is away: an event for the first (now from a link that never was the
    // node's), none for the second, which says nothing new.
    for conn in [2, 3] {
        let other = another_link(&app, conn, &token);
        let op = other.peer.get().unwrap().clone();
        let c = challenge(&other, &op).await;
        other.request(&op, l::method::HELLO, hello_with(&key2, Some(&c))).await.unwrap_err();
    }
    let v = health().await;
    assert_eq!(v["linkedNodes"], 0, "{v}");
    let warned = v["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().starts_with("build can't link"));
    assert!(warned, "{v}");
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let events = crate::db::recent_events_with_bodies(&app.db, crate::db::DEFAULT_TENANT, 20).await.unwrap();
    let refused: Vec<_> = events.iter().filter(|e| e["kind"] == "node.link_refused").collect();
    assert_eq!(refused.len(), 2, "once per reason: {events:?}");
    assert!(refused.iter().all(|e| e["summary"].as_str().unwrap().contains("sign key")), "{refused:?}");
    assert_eq!(refused.iter().filter(|e| e["summary"].as_str().unwrap().contains("never proved")).count(), 1);
    // A removed node's refusal is forgotten.
    crate::db::remove_node(&app.db, crate::db::DEFAULT_TENANT, "build").await.unwrap();
    let v = health().await;
    assert!(v["warnings"].as_array().unwrap().iter().all(|w| !w.as_str().unwrap().contains("build")), "{v}");
}
