//! A node joining a person's chain by invite, at the plane: a card kept only with the node's own age key and under an
//! ID no other node holds, served to the device, and a pending link proved by the node that sent the card, then taken.

use async_trait::async_trait;
use fleetlayer_plane::chain::{By, Device, Draft, Kind, Owner};
use fleetlayer_plane::chain_invite as ci;
use fleetlayer_plugin::{Handler, Peer};
use tokio::sync::Mutex;

use super::*;
use crate::browser_keys::tests::{PLANE, ed, planted};
use crate::chains::{NewPerson, configure, take};

const PERSON: &str = "p_owner0000000000000000";
const K: [u8; 32] = [42; 32];

fn at() -> i64 {
    now_ms() / 1000
}

/// The node `home`: proves whatever it's asked with `ed(5)` (its own checks are the node's, tested there).
#[derive(Default)]
struct Home {
    asked: Mutex<u32>,
}

#[async_trait]
impl Handler for Home {
    async fn request(&self, _peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
        assert_eq!(method, l::method::CHAIN_NODE_PROOF);
        *self.asked.lock().await += 1;
        let link: Link = serde_json::from_value(p["link"].clone()).unwrap();
        Ok(json!({"proof": crate::browser_keys::tests::b64(&ed(5).0.sign_raw(&link.link.bytes()))}))
    }
}

struct Quiet;

#[async_trait]
impl Handler for Quiet {
    async fn request(&self, _peer: &Peer, method: &str, _p: Value) -> Result<Value, RpcError> {
        Err(RpcError::method_not_found(method))
    }
}

#[allow(deprecated, reason = "a node still has a classic age key beside its post-quantum one")]
fn card() -> chain::Node {
    chain::Node {
        name: "home".into(),
        sign: ed(5).1,
        x25519: age::x25519::Identity::generate().to_public().to_string(),
        pq: age::pq::Identity::generate().to_public().to_string(),
        rented: false,
    }
}

/// A plane whose root admin `ed(1)` started their own chain, with nodes `home` (holding `card`'s age key, linked,
/// agreeing `chain-invite` when `able`) and `other`.
async fn plane(card: &chain::Node, able: bool) -> (Arc<App>, chain::State, Arc<Home>) {
    configure(true);
    let (app, root) = planted().await;
    let d = Draft {
        plane: PLANE.into(),
        root,
        owner: Owner::Person { id: PERSON.into() },
        chain: None,
        seq: 1,
        prev: None,
        at: at(),
        op: Op::Add { device: Device { key: ed(1).1, kind: Kind::Cli, label: "laptop".into(), login: None } },
        by: By::Admin { kid: ed(1).1.kid, root_version: 1 },
    };
    let first = d.clone().signed(&ed(1).0.sign_raw(&d.bytes()), None);
    let new_person = Some(NewPerson { handle: "owner".into(), name: None });
    let s = take(&app, &PostLink { link: first, new_person }, at()).await.unwrap();
    for n in ["home", "other"] {
        crate::db::enrol(&app.db, "default", n).await.unwrap();
    }
    enrolled(&app, "home", card).await;
    let (a_tx, a_rx) = tokio::sync::mpsc::channel(16);
    let (b_tx, b_rx) = tokio::sync::mpsc::channel(16);
    let home = Arc::new(Home::default());
    let (to_node, _) = fleetlayer_plugin::connect_frames(a_rx, b_tx, Arc::new(Quiet));
    let (_node_side, _) = fleetlayer_plugin::connect_frames(b_rx, a_tx, home.clone());
    let key = ("default".to_string(), "home".to_string());
    app.links.nodes.lock().await.insert(key.clone(), crate::link::NodeConn { peer: to_node, conn: 0 });
    let capabilities = if able { vec![CAPABILITY.into()] } else { vec![] };
    let contract =
        fleetlayer_protocol::contract::Answer { name: "link".into(), version: 1, capabilities, deprecations: vec![] };
    app.links.contracts.lock().await.insert(key, contract);
    (app, s, home)
}

/// Give node `name` the keys on `card`, its sign key proven as a hello proves it.
async fn enrolled(app: &App, name: &str, card: &chain::Node) {
    sqlx::query("UPDATE nodes SET public_key = ?, pq_public_key = ?, sign_key = ?, sign_key_proven = 1 WHERE name = ?")
        .bind(&card.x25519)
        .bind(&card.pq)
        .bind(crate::browser_keys::tests::b64(&ed(sign_seed(card)).0.public()))
        .bind(name)
        .execute(&app.db)
        .await
        .unwrap();
}

/// The seed of `card`'s sign key, among the few the tests use.
fn sign_seed(card: &chain::Node) -> u8 {
    (1..=9).find(|n| ed(*n).1 == card.sign).unwrap()
}

fn sent(card: &chain::Node) -> l::ChainCard {
    l::ChainCard { invite: ci::invite_id(&K), card: serde_json::to_value(card).unwrap(), tag: ci::card_tag(&K, card) }
}

/// The node link the person's laptop `ed(1)` signs for `card`, with no proof.
fn node_link(s: &chain::State, card: &chain::Node) -> Link {
    let d = Draft {
        plane: PLANE.into(),
        root: s.root.clone(),
        owner: s.owner.clone(),
        chain: Some(s.chain.clone()),
        seq: s.seq + 1,
        prev: Some(s.hash.clone()),
        at: at(),
        op: Op::Node { node: card.clone() },
        by: By::Device { kid: ed(1).1.kid },
    };
    d.clone().signed(&ed(1).0.sign_raw(&d.bytes()), None)
}

fn body(link: &Link) -> axum::body::Bytes {
    serde_json::to_vec(&json!({"invite": ci::invite_id(&K), "link": link})).unwrap().into()
}

#[tokio::test]
async fn a_card_is_kept_only_for_its_own_node_and_served_to_the_device() {
    let c = card();
    let (app, _, _) = plane(&c, true).await;
    // Another node can't send a card with home's age key.
    let e = super::card(&app, "default", "other", sent(&c)).await.unwrap_err();
    assert!(e.message.contains("age key"), "{}", e.message);
    super::card(&app, "default", "home", sent(&c)).await.unwrap();
    // Sent again (a resend after a restart) is fine.
    super::card(&app, "default", "home", sent(&c)).await.unwrap();
    // A bad ID.
    let mut bad = sent(&c);
    bad.invite = "NOTHEX".into();
    assert!(super::card(&app, "default", "home", bad).await.is_err());
    // The device reads it and checks the tag.
    let Json(v) = get(State(app.clone()), Path(ci::invite_id(&K))).await.unwrap();
    let got: chain::Node = serde_json::from_value(v["card"].clone()).unwrap();
    assert!(ci::check_tag(&K, &got, v["tag"].as_str().unwrap()).is_ok());
    let none = get(State(app.clone()), Path(ci::invite_id(&[7; 32]))).await.unwrap_err();
    assert_eq!(none.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn another_node_cant_take_an_invites_card() {
    let c = card();
    let (app, _, _) = plane(&c, true).await;
    super::card(&app, "default", "home", sent(&c)).await.unwrap();
    let mut theirs = card();
    theirs.name = "other".into();
    theirs.sign = ed(6).1;
    enrolled(&app, "other", &theirs).await;
    let e = super::card(&app, "default", "other", sent(&theirs)).await.unwrap_err();
    assert!(e.message.contains("another node"), "{}", e.message);
}

#[tokio::test]
async fn a_pending_link_is_proved_by_the_node_that_sent_its_card() {
    let c = card();
    let (app, s, home) = plane(&c, true).await;
    // No card yet: nobody to ask.
    let e = post(State(app.clone()), body(&node_link(&s, &c))).await.unwrap_err();
    assert_eq!(e.0, StatusCode::NOT_FOUND);
    super::card(&app, "default", "home", sent(&c)).await.unwrap();
    // A link for a card no node sent (the plane swapping keys in) has nobody to prove it.
    let mut swapped = c.clone();
    swapped.pq = card().pq;
    let e = post(State(app.clone()), body(&node_link(&s, &swapped))).await.unwrap_err();
    assert_eq!(e.0, StatusCode::NOT_FOUND);
    assert_eq!(*home.asked.lock().await, 0);
    let Json(v) = post(State(app.clone()), body(&node_link(&s, &c))).await.unwrap();
    assert_eq!(v["seq"], 2);
    assert_eq!(v["nodes"][0]["name"], "home");
    assert_eq!(*home.asked.lock().await, 1);
    // The card is used up.
    assert_eq!(get(State(app.clone()), Path(ci::invite_id(&K))).await.unwrap_err().0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn only_a_node_that_agreed_is_asked() {
    let c = card();
    let (app, s, home) = plane(&c, false).await;
    super::card(&app, "default", "home", sent(&c)).await.unwrap();
    let e = post(State(app.clone()), body(&node_link(&s, &c))).await.unwrap_err();
    assert_eq!(e.0, StatusCode::CONFLICT);
    assert_eq!(*home.asked.lock().await, 0);
}

#[tokio::test]
async fn a_card_carries_only_the_keys_the_node_proved() {
    let c = card();
    let (app, _, _) = plane(&c, true).await;
    // Another sign key, or another post-quantum key.
    let mut other_sign = c.clone();
    other_sign.sign = ed(7).1;
    let mut other_pq = c.clone();
    other_pq.pq = card().pq;
    for bad in [other_sign, other_pq] {
        let mut s = sent(&bad);
        s.tag = ci::card_tag(&K, &bad);
        assert!(super::card(&app, "default", "home", s).await.is_err());
    }
    // A sign key the hello didn't prove.
    sqlx::query("UPDATE nodes SET sign_key_proven = 0 WHERE name = 'home'").execute(&app.db).await.unwrap();
    let e = super::card(&app, "default", "home", sent(&c)).await.unwrap_err();
    assert!(e.message.contains("proved"), "{}", e.message);
    // Too big.
    let mut big = sent(&c);
    big.card["name"] = json!("x".repeat(5000));
    assert!(super::card(&app, "default", "home", big).await.is_err());
}

#[tokio::test]
async fn a_node_keeps_one_card() {
    let c = card();
    let (app, _, _) = plane(&c, true).await;
    super::card(&app, "default", "home", sent(&c)).await.unwrap();
    let mut next = sent(&c);
    next.invite = ci::invite_id(&[8; 32]);
    super::card(&app, "default", "home", next).await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM chain_cards").fetch_one(&app.db).await.unwrap();
    assert_eq!(n, 1);
    assert_eq!(get(State(app.clone()), Path(ci::invite_id(&K))).await.unwrap_err().0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_pending_link_needs_its_invite_the_chains_head_and_few_tries() {
    let c = card();
    let (app, s, home) = plane(&c, true).await;
    super::card(&app, "default", "home", sent(&c)).await.unwrap();
    // Another invite's ID.
    let other = serde_json::to_vec(&json!({"invite": ci::invite_id(&[3; 32]), "link": node_link(&s, &c)})).unwrap();
    assert_eq!(post(State(app.clone()), other.into()).await.unwrap_err().0, StatusCode::NOT_FOUND);
    // Behind the head: refused before the node is asked, and the card stays.
    let mut behind = node_link(&s, &c);
    behind.link.seq = 5;
    assert_eq!(post(State(app.clone()), body(&behind)).await.unwrap_err().0, StatusCode::CONFLICT);
    assert_eq!(*home.asked.lock().await, 0);
    assert!(get(State(app.clone()), Path(ci::invite_id(&K))).await.is_ok());
    // A few tries per card: that was the first.
    for _ in 1..PENDING_TRIES {
        let _ = post(State(app.clone()), body(&behind)).await;
    }
    assert_eq!(post(State(app.clone()), body(&node_link(&s, &c))).await.unwrap_err().0, StatusCode::TOO_MANY_REQUESTS);
}
