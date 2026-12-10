use std::sync::{Arc, Mutex};

use axum::extract::{Query, State};
use axum::routing::get;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};

use super::*;

const NAME: &str = "k7m2qx4fpa.fleetlayer.link";
/// When the name was claimed.
const FLOOR: i64 = 1_800_000_000;

fn pin(byte: u8) -> String {
    URL_SAFE_NO_PAD.encode([byte; 32])
}

fn issuance(id: &str, names: &[&str], key: u8, not_before: i64) -> Value {
    let at = |t: i64| jiff::Timestamp::from_second(t).unwrap().to_string();
    json!({"id": id, "dns_names": names, "pubkey_sha256": hex::encode([key; 32]), "not_before": at(not_before),
        "not_after": at(not_before + 90 * 86_400), "tbs_sha256": "x", "cert_sha256": "x"})
}

/// The stand-in's issuances and the queries it got.
type Shared = (Arc<Mutex<Vec<Value>>>, Arc<Mutex<Vec<String>>>);

/// A stand-in Cert Spotter: pages of `per_page` from `issuances`, after the cursor given; it records each query.
async fn cert_spotter(issuances: Arc<Mutex<Vec<Value>>>, queries: Arc<Mutex<Vec<String>>>) -> String {
    let app = axum::Router::new()
        .route(
            "/v1/issuances",
            get(|State((all, seen)): State<Shared>,
                 Query(q): Query<std::collections::HashMap<String, String>>| async move {
                let mut keys: Vec<_> = q.iter().map(|(k, v)| format!("{k}={v}")).collect();
                keys.sort();
                seen.lock().unwrap().push(keys.join("&"));
                let all = all.lock().unwrap().clone();
                let start = match q.get("after") {
                    Some(a) => all.iter().position(|i| i["id"] == a.as_str()).map_or(all.len(), |p| p + 1),
                    None => 0,
                };
                axum::Json(Value::Array(all.into_iter().skip(start).take(2).collect()))
            }),
        )
        .with_state((issuances, queries));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

#[tokio::test]
async fn a_certificate_for_the_name_on_another_key_is_reported_wildcards_included() {
    let dir = tempfile::tempdir().unwrap();
    let issuances = Arc::new(Mutex::new(vec![
        // Before the name was claimed, on a key long gone: not judged.
        issuance("1", &[NAME], 0x22, FLOOR - 30 * 86_400),
        // The plane's own certificate, from just after the claim (CAs date it an hour early).
        issuance("2", &[NAME], 0x11, FLOOR - 3600),
        // A wildcard over every relay name, on someone else's key.
        issuance("3", &["*.fleetlayer.link"], 0x33, FLOOR + 86_400),
    ]));
    let queries = Arc::new(Mutex::new(vec![]));
    let api = cert_spotter(issuances.clone(), queries.clone()).await;
    let http = reqwest::Client::new();
    let now = FLOOR + 2 * 86_400;
    let mut w = Watch::new(NAME, &api, dir.path(), FLOOR, now);
    w.check(&http, &[pin(0x11)], now).await.unwrap();
    let (degraded, warnings) = w.health(now);
    assert_eq!(degraded.len(), 1, "{degraded:?}");
    assert!(degraded[0].contains("*.fleetlayer.link") && degraded[0].contains("issuance 3"), "{degraded:?}");
    assert!(warnings.is_empty(), "{warnings:?}");
    // Every query asks for wildcards and the names, and pages on with the cursor.
    let q = queries.lock().unwrap().clone();
    assert!(q.iter().all(|q| q.contains("match_wildcards=true") && q.contains(&format!("domain={NAME}"))), "{q:?}");
    assert!(!q[0].contains("after=") && q[1].contains("after=2"), "{q:?}");

    // Kept across a restart; the next check asks only after the last one seen.
    let mut w = Watch::new(NAME, &api, dir.path(), FLOOR, now);
    assert_eq!(w.health(now).0.len(), 1);
    issuances.lock().unwrap().push(issuance("4", &[NAME], 0x11, now));
    w.check(&http, &[pin(0x11)], now).await.unwrap();
    assert!(queries.lock().unwrap()[q.len()].contains("after=3"));
    assert_eq!(w.health(now).0.len(), 1, "the plane's own renewal adds nothing");

    // After a rotation, a new certificate on the old key is someone else's too.
    issuances.lock().unwrap().push(issuance("5", &[NAME], 0x11, now + 60));
    w.check(&http, &[pin(0x44)], now + 120).await.unwrap();
    assert_eq!(w.health(now + 120).0.len(), 2);
    // Gone once it has expired.
    let later = now + 200 * 86_400;
    w.check(&http, &[pin(0x44)], later).await.unwrap();
    assert!(w.health(later).0.is_empty());
}

#[tokio::test]
async fn a_watcher_that_gets_no_answer_for_a_day_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = Watch::new(NAME, "http://127.0.0.1:9", dir.path(), FLOOR, FLOOR);
    assert!(w.check(&reqwest::Client::new(), &[pin(0x11)], FLOOR).await.is_err());
    assert!(w.health(FLOOR + 3600).1.is_empty());
    let (_, warnings) = w.health(FLOOR + 86_400);
    assert!(warnings[0].contains("no answer from the Certificate Transparency check for 24 hours"), "{warnings:?}");
}

#[tokio::test]
async fn the_floor_from_the_first_start_survives_a_move() {
    let dir = tempfile::tempdir().unwrap();
    let issuances = Arc::new(Mutex::new(vec![issuance("1", &[NAME], 0x33, FLOOR + 3600)]));
    let api = cert_spotter(issuances, Arc::new(Mutex::new(vec![]))).await;
    // Started once at the claim, then moved before any check: the copy's relay key has a newer file time.
    Watch::new(NAME, &api, dir.path(), FLOOR, FLOOR);
    let moved = FLOOR + 86_400;
    let mut w = Watch::new(NAME, &api, dir.path(), moved, moved);
    w.check(&reqwest::Client::new(), &[pin(0x11)], moved).await.unwrap();
    assert_eq!(w.health(moved).0.len(), 1, "a certificate from between the claim and the move is still judged");
}
