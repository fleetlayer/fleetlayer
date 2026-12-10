//! A message to a node that's reconnecting (a restart of the plane or of the node) waits for it briefly instead of
//! being told the node is offline (sc-11938).

use std::time::Duration;

use fleetlayer_protocol::ext::{DeliveryKind, From};
use fleetlayer_protocol::link::DeliverRequest;

use super::relink::{RELINK_WAIT, relinked};
use super::tests::start::{fleet, link};
use super::*;

fn message(deadline_ms: Option<u64>) -> DeliverRequest {
    DeliverRequest {
        name: String::new(),
        delivery_id: "d-relink".into(),
        deadline_ms,
        kind: DeliveryKind::Message,
        subkind: None,
        untrusted: false,
        from: From { label: "planning (home)".into(), ..Default::default() },
        text: "hello".into(),
        outside_data: false,
        untrusted_sender: false,
        queue: false,
        repeat_key: None,
        outside_token: None,
        address: None,
        usage_notice: false,
        child_last: None,
        session_rules: None,
    }
}

/// laptop answered a moment ago and links again 300 ms after the message: it's delivered, not refused as offline.
#[tokio::test]
async fn a_message_to_a_node_that_links_again_moments_later_is_delivered() {
    let (app, _home) = fleet().await;
    db::node_alive(&app.db, "default", "laptop").await.unwrap();
    let later = app.clone();
    let linking = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let fake = link(&later, "laptop").await;
        later.links.fleet_touched();
        fake
    });
    deliver(&app, "default", "review@laptop", message(Some(30_000))).await.unwrap();
    let laptop = linking.await.unwrap();
    assert_eq!(laptop.served.lock().await.len(), 1, "delivered once laptop was back");
}

/// Not back within the wait: the sender hears it's reconnecting, never that it's offline; an event nobody waits on
/// doesn't wait at all.
#[tokio::test]
async fn a_node_still_reconnecting_is_said_as_such() {
    let (app, _home) = fleet().await;
    db::node_alive(&app.db, "default", "laptop").await.unwrap();
    let e = relinked(&app, "default", "laptop", Some(db::now_ms() - 5_000), Duration::from_millis(200))
        .await
        .err()
        .unwrap();
    assert!(e.starts_with("is reconnecting (it answered 5s ago"), "{e}");
    let at = std::time::Instant::now();
    let e = deliver(&app, "default", "review@laptop", message(None)).await.err().unwrap();
    assert!(e.message.contains("node laptop is reconnecting") && !e.message.contains("offline"), "{}", e.message);
    assert!(at.elapsed() < Duration::from_secs(2), "an event isn't held up");
}

/// A node gone for longer is offline, at once.
#[tokio::test]
async fn a_node_gone_for_minutes_is_offline_at_once() {
    let (app, _home) = fleet().await;
    let at = std::time::Instant::now();
    let e = relinked(&app, "default", "laptop", Some(db::now_ms() - 600_000), RELINK_WAIT).await.err().unwrap();
    assert_eq!(e, "is offline");
    assert!(relinked(&app, "default", "laptop", None, RELINK_WAIT).await.is_err());
    assert!(at.elapsed() < Duration::from_secs(2));
}
