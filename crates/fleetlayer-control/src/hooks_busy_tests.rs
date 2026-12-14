//! A delivery that comes while the database is too busy to find its endpoint (sc-10629).

use axum::extract::{Path, Query, State};
use serde_json::json;

use super::tests::commits::fleet;
use super::*;

/// Every connection held (a long write, a burst of reads): the sender gets a 503 saying why, with a time to try again,
/// within the wait, instead of an empty error after its own timeout or a 200 that loses the delivery. Once the
/// database is free, the same delivery is taken.
#[tokio::test]
async fn a_delivery_the_database_is_too_busy_for_gets_a_503_saying_so() {
    let (app, _inbox, _) = fleet().await;
    let (endpoint, secret) = db::add_endpoint(&app.db, "default", "busy-github", "ci", None, false).await.unwrap();
    let post = |app: Arc<App>| {
        let (id, secret) = (endpoint.id.clone(), secret.clone());
        async move {
            let body = json!({"zen": "Keep it logically awesome."}).to_string();
            let mut headers = HeaderMap::new();
            headers.insert("x-github-event", "ping".parse().unwrap());
            receive(State(app), Path((id, secret)), Query(HashMap::new()), headers, Bytes::from(body)).await
        }
    };

    // The test database has one connection: holding it is a pool with none free.
    let held = app.db.acquire().await.unwrap();
    let started = std::time::Instant::now();
    let r = post(app.clone()).await;
    assert!(started.elapsed() < HOOK_DB_WAIT * 5, "answered within its wait: {:?}", started.elapsed());
    assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(r.headers()[axum::http::header::RETRY_AFTER], "60");
    let text = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
    let text = String::from_utf8_lossy(&text);
    assert!(text.contains("too busy") && text.contains("Send it again"), "{text}");

    drop(held);
    assert_eq!(post(app.clone()).await.status(), StatusCode::OK);
}

/// The commit of [`super::tests::run`]'s runs.
const RUN_SHA: &str = "1a2b3c4d5e6f70811a2b3c4d5e6f70811a2b3c4d";

/// An endpoint whose deliveries are all still being handled refuses the next with a 503 saying so, instead of piling up
/// tasks that each hold a payload (the memory alarm of 14 Dec 2026). A CI run's own event is still taken: a commit's
/// subscriptions count its runs from them (sc-10651). Once a place is free, deliveries are taken again.
#[tokio::test]
async fn an_endpoint_with_every_place_taken_refuses_all_but_ci_runs() {
    let (app, _inbox, _) = fleet().await;
    let (endpoint, secret) = db::add_endpoint(&app.db, "default", "github-org", "ci", None, false).await.unwrap();
    let post = |event: &'static str, body: Vec<u8>| {
        let (app, id, secret) = (app.clone(), endpoint.id.clone(), secret.clone());
        async move {
            let mut headers = HeaderMap::new();
            headers.insert("x-github-event", event.parse().unwrap());
            receive(State(app), Path((id, secret)), Query(HashMap::new()), headers, Bytes::from(body)).await
        }
    };
    let status =
        json!({"state": "pending", "sha": "a".repeat(40), "repository": {"full_name": "fleetlayer/fleetlayer"}})
            .to_string()
            .into_bytes();

    let held: Vec<_> = (0..queue::HANDLING_PER_ENDPOINT).map(|_| app.hook_limits.handling.take(&endpoint.id)).collect();
    assert!(held.iter().all(Option::is_some));
    let r = post("status", status.clone()).await;
    assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
    let text = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
    assert!(String::from_utf8_lossy(&text).contains("still being handled"), "{text:?}");

    let run = super::tests::run("CI", 7, "requested", None).to_string().into_bytes();
    assert_eq!(post("workflow_run", run).await.status(), StatusCode::OK, "a run's event is never refused");
    let mut pending = vec![];
    for _ in 0..100 {
        pending = db::commit_state(&app.db, "default", "ci", "fleetlayer/fleetlayer", RUN_SHA).await.unwrap().0;
        if !pending.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(pending, ["CI"], "the run was recorded");

    drop(held);
    assert_eq!(post("status", status).await.status(), StatusCode::OK);
}
