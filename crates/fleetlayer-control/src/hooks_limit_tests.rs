//! An endpoint's deliveries in a minute (sc-10651): a signed endpoint takes far more than an unsigned one, and a CI
//! run's own event from it is never dropped, since a commit's subscriptions count its runs from them.

use std::time::Duration;

use hmac::{Hmac, KeyInit, Mac};

use super::tests::commits::fleet;
use super::tests::run;
use super::*;

const SHA: &str = "1a2b3c4d5e6f70811a2b3c4d5e6f70811a2b3c4d";

fn signed(event: &str, delivery: &str, body: &[u8]) -> HeaderMap {
    let mut m = <Hmac<sha2::Sha256> as KeyInit>::new_from_slice(b"shh").unwrap();
    m.update(body);
    let mut h = HeaderMap::new();
    h.insert("x-github-event", event.parse().unwrap());
    h.insert("x-github-delivery", delivery.parse().unwrap());
    h.insert("x-hub-signature-256", format!("sha256={}", hex::encode(m.finalize().into_bytes())).parse().unwrap());
    h
}

async fn post(app: &Arc<App>, id: &str, secret: &str, headers: HeaderMap, body: &[u8]) -> StatusCode {
    receive(
        State(app.clone()),
        Path((id.to_string(), secret.to_string())),
        Query(HashMap::new()),
        headers,
        Bytes::copy_from_slice(body),
    )
    .await
    .status()
}

/// The endpoint's deliveries counted in the last minute.
async fn counted(app: &App, id: &str) -> usize {
    app.hook_limits.recent.lock().await.get(id).map_or(0, Vec::len)
}

#[tokio::test]
async fn a_busy_signed_endpoint_still_records_every_run() {
    let (app, _inbox, _) = fleet().await;
    let (e, secret) = db::add_endpoint(&app.db, "default", "github-org", "ci", Some("shh"), false).await.unwrap();
    let status = br#"{"state":"pending","sha":"1a2b3c4d5e6f70811a2b3c4d5e6f70811a2b3c4d","repository":{"full_name":"fleetlayer/fleetlayer"}}"#;

    // An organisation's webhook past the unsigned limit is still taken.
    for i in 0..PER_MINUTE + 1 {
        assert_eq!(
            post(&app, &e.id, &secret, signed("status", &format!("s{i}"), status), status).await,
            StatusCode::OK
        );
    }
    assert_eq!(counted(&app, &e.id).await, PER_MINUTE + 1, "none dropped");

    // At the signed limit, a status is dropped but a run's `requested` is recorded, uncounted.
    app.hook_limits.recent.lock().await.insert(e.id.clone(), vec![Instant::now(); SIGNED_PER_MINUTE]);
    post(&app, &e.id, &secret, signed("status", "s-over", status), status).await;
    let body = run("CI", 7, "requested", None).to_string().into_bytes();
    assert_eq!(post(&app, &e.id, &secret, signed("workflow_run", "r1", &body), &body).await, StatusCode::OK);
    let mut pending = vec![];
    for _ in 0..100 {
        pending = db::commit_state(&app.db, "default", "ci", "fleetlayer/fleetlayer", SHA).await.unwrap().0;
        if !pending.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(pending, ["CI"], "the queued run is pending, so the commit's summary waits for it");
    assert_eq!(counted(&app, &e.id).await, SIGNED_PER_MINUTE, "the dropped status and the run aren't counted");
}

#[tokio::test]
async fn an_unsigned_endpoint_drops_past_its_limit() {
    let (app, _inbox, _) = fleet().await;
    let (e, secret) = db::add_endpoint(&app.db, "default", "generic", "ci", None, false).await.unwrap();
    for _ in 0..PER_MINUTE + 5 {
        post(&app, &e.id, &secret, HeaderMap::new(), b"{}").await;
    }
    assert_eq!(counted(&app, &e.id).await, PER_MINUTE);
}

/// Every place of the endpoint taken: the deliveries being handled, as if each still waited (the memory alarm of 14 Dec
/// 2026).
fn fill(app: &App, id: &str) -> Vec<tokio::sync::OwnedSemaphorePermit> {
    (0..queue::HANDLING_PER_ENDPOINT).map(|_| app.hook_limits.handling.take(id).expect("a free place")).collect()
}

/// A signed endpoint with every place taken refuses a status with a 503 saying so, but still takes a CI run's event, a
/// pull request and a merge group: commit subscriptions count runs from the first (sc-10651), and merge waiters hear of
/// a merge from the others. Once a place is free, a status is taken again.
#[tokio::test]
async fn a_full_signed_endpoint_refuses_all_but_runs_pull_requests_and_merge_groups() {
    let (app, _inbox, _) = fleet().await;
    let (e, secret) = db::add_endpoint(&app.db, "default", "github-org", "ci", Some("shh"), false).await.unwrap();
    let status = br#"{"state":"pending","sha":"1a2b3c4d5e6f70811a2b3c4d5e6f70811a2b3c4d","repository":{"full_name":"fleetlayer/fleetlayer"}}"#;
    let held = fill(&app, &e.id);
    let refused = receive(
        State(app.clone()),
        Path((e.id.clone(), secret.clone())),
        Query(HashMap::new()),
        signed("status", "s1", status),
        Bytes::copy_from_slice(status),
    )
    .await;
    assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
    let text = axum::body::to_bytes(refused.into_body(), 4096).await.unwrap();
    assert!(String::from_utf8_lossy(&text).contains("still being handled"), "{text:?}");

    let body = run("CI", 7, "requested", None).to_string().into_bytes();
    assert_eq!(post(&app, &e.id, &secret, signed("workflow_run", "r1", &body), &body).await, StatusCode::OK);
    let pr = br#"{"action":"closed","number":5,"pull_request":{"number":5,"merged":true},"repository":{"full_name":"fleetlayer/fleetlayer"}}"#;
    assert_eq!(post(&app, &e.id, &secret, signed("pull_request", "p1", pr), pr).await, StatusCode::OK);
    let group = br#"{"action":"checks_requested","repository":{"full_name":"fleetlayer/fleetlayer"}}"#;
    assert_eq!(post(&app, &e.id, &secret, signed("merge_group", "m1", group), group).await, StatusCode::OK);
    let mut pending = vec![];
    for _ in 0..100 {
        pending = db::commit_state(&app.db, "default", "ci", "fleetlayer/fleetlayer", SHA).await.unwrap().0;
        if !pending.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(pending, ["CI"], "the run was recorded");

    drop(held);
    assert_eq!(post(&app, &e.id, &secret, signed("status", "s2", status), status).await, StatusCode::OK);
}

/// An unsigned endpoint's places bound every delivery: anyone can name a delivery a workflow run in its headers.
#[tokio::test]
async fn a_full_unsigned_endpoint_refuses_even_a_run() {
    let (app, _inbox, _) = fleet().await;
    let (e, secret) = db::add_endpoint(&app.db, "default", "generic", "ci", None, false).await.unwrap();
    let _held = fill(&app, &e.id);
    let body = run("CI", 7, "requested", None).to_string().into_bytes();
    let mut h = HeaderMap::new();
    h.insert("x-github-event", "workflow_run".parse().unwrap());
    assert_eq!(post(&app, &e.id, &secret, h, &body).await, StatusCode::SERVICE_UNAVAILABLE);
    let mut h = HeaderMap::new();
    h.insert("circleci-event-type", "workflow-completed".parse().unwrap());
    assert_eq!(post(&app, &e.id, &secret, h, b"{}").await, StatusCode::SERVICE_UNAVAILABLE);
}

#[test]
fn the_events_always_taken_and_how_a_refusal_names_them() {
    let h = |k: &'static str, v: &str| {
        let mut h = HeaderMap::new();
        h.insert(k, v.parse().unwrap());
        h
    };
    for e in ["workflow_run", "pull_request", "merge_group"] {
        assert!(queue::always_taken(&h("x-github-event", e)), "{e}");
    }
    assert!(queue::always_taken(&h("circleci-event-type", "workflow-completed")));
    assert!(!queue::always_taken(&h("x-github-event", "status")));
    assert!(!queue::always_taken(&h("circleci-event-type", "job-completed")));
    assert_eq!(queue::kind(&h("x-github-event", "status")), "status");
    assert_eq!(queue::kind(&h("circleci-event-type", "job-completed")), "job-completed");
    assert_eq!(queue::kind(&HeaderMap::new()), "unknown");
}

/// A Standard Webhooks delivery signed with the endpoint's secret, with `id`, timestamped now.
fn standard(id: &str, secret: &[u8], body: &[u8]) -> HeaderMap {
    standard_at(id, secret, body, 0)
}

/// The same, stamped `ahead` seconds ahead of our clock (a sender whose clock runs fast).
fn standard_at(id: &str, secret: &[u8], body: &[u8], ahead: u64) -> HeaderMap {
    use base64::Engine;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() + ahead;
    let mut m = <Hmac<sha2::Sha256> as KeyInit>::new_from_slice(secret).unwrap();
    m.update(format!("{id}.{now}.").as_bytes());
    m.update(body);
    let sig = base64::engine::general_purpose::STANDARD.encode(m.finalize().into_bytes());
    let mut h = HeaderMap::new();
    h.insert("webhook-id", id.parse().unwrap());
    h.insert("webhook-timestamp", now.to_string().parse().unwrap());
    h.insert("webhook-signature", format!("v1,{sig}").parse().unwrap());
    h.insert("content-type", "application/json".parse().unwrap());
    h
}

/// sc-12459: the same signed delivery sent again inside its five minutes is answered and published once.
#[tokio::test]
async fn a_repeated_standard_webhooks_delivery_is_published_once() {
    let (app, _inbox, _) = fleet().await;
    let (e, secret) = db::add_endpoint(&app.db, "default", "deploys", "ci", Some("shh"), false).await.unwrap();
    let body = br#"{"summary":"deployed"}"#;
    let events = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM events WHERE source = 'deploys webhook'")
            .fetch_one(&app.db)
            .await
            .unwrap()
    };
    assert_eq!(post(&app, &e.id, &secret, standard("msg_1", b"shh", body), body).await, StatusCode::OK);
    assert_eq!(post(&app, &e.id, &secret, standard("msg_1", b"shh", body), body).await, StatusCode::OK);
    assert_eq!(post(&app, &e.id, &secret, standard("msg_2", b"shh", body), body).await, StatusCode::OK);
    for _ in 0..50 {
        if events().await >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(events().await, 2, "msg_1 once, msg_2 once");
    // Signed with another secret, the same id is refused, and never marks the id as taken.
    assert_eq!(post(&app, &e.id, &secret, standard("msg_3", b"other", body), body).await, StatusCode::UNAUTHORIZED);
    assert!(!app.hook_limits.replays.repeat(&e.id, "msg_3", Instant::now()));
    // Stamped four minutes ahead of our clock, it verifies for nine more: its id is kept past our five minutes.
    let ahead = standard_at("msg_4", b"shh", body, 240);
    assert_eq!(post(&app, &e.id, &secret, ahead, body).await, StatusCode::OK);
    assert!(app.hook_limits.replays.repeat(&e.id, "msg_4", Instant::now() + Duration::from_secs(420)));
}
