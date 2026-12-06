//! Watching a linked node: one that stops answering (a laptop gone to sleep) is dropped soon after a request to it
//! goes unanswered, and one that's only slow to answer a request is kept.

use super::watch::{Pings, watch_node};
use super::*;

/// The node's side of a link in a test: answers pings until it's told to go quiet, and never answers `slow`.
struct TestNode {
    quiet: Arc<std::sync::atomic::AtomicBool>,
}

#[async_trait]
impl Handler for TestNode {
    async fn request(&self, _peer: &Peer, method: &str, _params: Value) -> Result<Value, RpcError> {
        if method == "slow" || self.quiet.load(Ordering::Relaxed) {
            std::future::pending::<()>().await;
        }
        Ok(json!({}))
    }
}

/// A test app, node "build"'s token, and the control plane's peer for a link to a node that answers until `quiet`.
async fn linked_build() -> (Arc<App>, String, Peer, Arc<std::sync::atomic::AtomicBool>) {
    let db = crate::db::open_memory().await.unwrap();
    let token = crate::db::enrol(&db, crate::db::DEFAULT_TENANT, "build").await.unwrap();
    let app = Arc::new(App {
        db,
        links: Default::default(),
        hook_limits: Default::default(),
        admin_token_hash: Default::default(),
        streams: Default::default(),
        authz: Default::default(),
        audit: crate::audit::Audit::new(None),
    });
    let quiet = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (to_node, from_plane) = mpsc::channel(64);
    let (to_plane, from_node) = mpsc::channel(64);
    let (plane, _) = fleetlayer_plugin::connect_frames(from_node, to_node, Arc::new(TestNode { quiet: quiet.clone() }));
    let node = TestNode { quiet: quiet.clone() };
    // The node's side runs on in its own task for the test.
    let _ = fleetlayer_plugin::connect_frames(from_plane, to_plane, Arc::new(node));
    (app, crate::db::hash(&token), plane, quiet)
}

fn watch(app: &Arc<App>, token_hash: &str, plane: &Peer, every: Duration) -> tokio::task::JoinHandle<Ended> {
    let pings = Pings { every, wait: Duration::from_millis(200) };
    let who = (crate::db::DEFAULT_TENANT.to_string(), "build".to_string());
    tokio::spawn(watch_node(app.clone(), who, 1, token_hash.into(), plane.clone(), pings))
}

/// A node that went quiet is dropped right after a request to it goes unanswered, long before its next ping.
#[tokio::test]
async fn a_quiet_node_is_dropped_after_an_unanswered_request() {
    let (app, token_hash, plane, quiet) = linked_build().await;
    let watching = watch(&app, &token_hash, &plane, Duration::from_secs(3600));
    quiet.store(true, Ordering::Relaxed);
    let e = plane.request_within::<_, Value>("send", &json!({}), Duration::from_millis(100)).await.unwrap_err();
    assert!(e.message.contains("didn't answer within"), "{}", e.message);
    let ended = tokio::time::timeout(Duration::from_secs(5), watching).await.expect("dropped at once").unwrap();
    assert!(matches!(ended, Ended::Unanswered), "dropped as unanswered");
}

/// A node that only took long over one request still answers its ping: its link is kept.
#[tokio::test]
async fn a_slow_request_alone_keeps_the_link() {
    let (app, token_hash, plane, _quiet) = linked_build().await;
    let watching = watch(&app, &token_hash, &plane, Duration::from_secs(3600));
    for _ in 0..3 {
        plane.request_within::<_, Value>("slow", &json!({}), Duration::from_millis(50)).await.unwrap_err();
    }
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(!watching.is_finished(), "it answered its pings");
    watching.abort();
}

/// Without any request, a node that stops answering is dropped after its missed pings.
#[tokio::test]
async fn a_node_that_misses_its_pings_is_dropped() {
    let (app, token_hash, plane, quiet) = linked_build().await;
    let watching = watch(&app, &token_hash, &plane, Duration::from_millis(100));
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!watching.is_finished(), "answering");
    quiet.store(true, Ordering::Relaxed);
    let ended = tokio::time::timeout(Duration::from_secs(5), watching).await.expect("dropped").unwrap();
    assert!(matches!(ended, Ended::Silent), "dropped as silent");
}

#[test]
fn a_sleeping_node_shows_offline_within_a_minute() {
    // Its last answer just before a ping: then each missed ping takes a round and the wait.
    let worst = (PING_EVERY + PING_WAIT) * MISSED_PINGS;
    assert!(worst <= Duration::from_secs(60), "{worst:?}");
}
