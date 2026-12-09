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
