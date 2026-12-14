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
