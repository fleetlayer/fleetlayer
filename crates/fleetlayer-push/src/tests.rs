use std::sync::Mutex;

use axum::body::Body;
use axum::http::Request;
use tower::ServiceExt;

use super::*;

/// Delivery that records what it was asked to send, and answers what the test chose.
#[derive(Default)]
struct Fake {
    sent: Mutex<Vec<(Device, Push)>>,
    answer: Mutex<Option<Outcome>>,
}

#[async_trait::async_trait]
impl Deliver for Arc<Fake> {
    fn platforms(&self, app: &str) -> Vec<&'static str> {
        if app == "ai.example.app" { vec!["apns", "apns-sandbox", "fcm"] } else { vec![] }
    }
    async fn deliver(&self, d: &Device, push: &Push) -> Outcome {
        self.sent.lock().unwrap().push((d.clone(), push.clone()));
        self.answer.lock().unwrap().take().unwrap_or(Outcome::Sent)
    }
}

const APNS_TOKEN: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";

async fn relay(limits: config::Limits) -> (Router, Arc<Fake>, Arc<Relay>) {
    let db = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
    sqlx::migrate!("./migrations").run(&db).await.unwrap();
    let fake = Arc::new(Fake::default());
    let c = config::Config {
        listen: String::new(),
        state_dir: "/nonexistent".into(),
        client_address_header: None,
        apps: Default::default(),
        limits,
        check: None,
    };
    let relay = Arc::new(Relay::new(db, Box::new(fake.clone()), &c).unwrap());
    (router(relay.clone()), fake, relay)
}

async fn call(app: &Router, method: &str, path: &str, bearer: Option<&str>, body: Value) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json");
    if let Some(b) = bearer {
        req = req.header("authorization", format!("Bearer {b}"));
    }
    let mut req = req.body(Body::from(body.to_string())).unwrap();
    req.extensions_mut().insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 9))));
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn registered(app: &Router) -> (String, String) {
    let (s, v) = call(
        app,
        "POST",
        "/v1/devices",
        None,
        // A field this relay doesn't know (from a newer app) is ignored (docs/compatibility.md).
        json!({"app": "ai.example.app", "platform": "apns", "token": APNS_TOKEN, "fromANewerApp": true}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    (v["handle"].as_str().unwrap().to_string(), v["key"].as_str().unwrap().to_string())
}

fn sealed() -> String {
    base64::engine::general_purpose::STANDARD.encode(b"age-encryption.org/v1 (sealed bytes)")
}

#[tokio::test]
async fn a_phone_registers_and_its_handle_is_pushed_to() {
    let (app, fake, relay) = relay(Default::default()).await;
    let (handle, _) = registered(&app).await;
    assert!(handle.starts_with("ph_"));
    let stored: (String,) = sqlx::query_as("SELECT handle_hash FROM devices").fetch_one(&relay.db).await.unwrap();
    assert_ne!(stored.0, handle, "only the handle's hash is kept");

    let (s, _) = call(
        &app,
        "POST",
        "/v1/push",
        None,
        json!({"handle": handle, "sealed": sealed(), "collapse": "c1", "urgent": true}),
    )
    .await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let sent = fake.sent.lock().unwrap();
    let (d, p) = &sent[0];
    assert_eq!((d.app.as_str(), d.platform.as_str(), d.token.as_str()), ("ai.example.app", "apns", APNS_TOKEN));
    assert_eq!((p.sealed.as_deref(), p.collapse.as_deref(), p.urgent), (Some(sealed().as_str()), Some("c1"), true));
}

#[tokio::test]
async fn registration_is_refused_for_other_apps_platforms_and_tokens() {
    let (app, _, _) = relay(Default::default()).await;
    for (body, error) in [
        (json!({"app": "com.other", "platform": "apns", "token": APNS_TOKEN}), "unknown_app"),
        (json!({"app": "ai.example.app", "platform": "web", "token": APNS_TOKEN}), "unknown_platform"),
        (json!({"app": "ai.example.app", "platform": "apns", "token": "not hex"}), "bad_token"),
    ] {
        let (s, v) = call(&app, "POST", "/v1/devices", None, body).await;
        assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some(error)));
    }
}

#[tokio::test]
async fn an_unknown_handle_is_gone_and_a_raw_token_is_no_handle() {
    let (app, fake, _) = relay(Default::default()).await;
    for handle in ["ph_nothing", APNS_TOKEN] {
        let (s, v) = call(&app, "POST", "/v1/push", None, json!({"handle": handle, "sealed": sealed()})).await;
        assert_eq!((s, v["error"].as_str()), (StatusCode::GONE, Some("gone")));
    }
    assert!(fake.sent.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_token_apple_or_google_refuses_removes_the_registration() {
    let (app, fake, _) = relay(Default::default()).await;
    let (handle, _) = registered(&app).await;
    *fake.answer.lock().unwrap() = Some(Outcome::Gone);
    let (s, _) = call(&app, "POST", "/v1/push", None, json!({"handle": handle, "sealed": sealed()})).await;
    assert_eq!(s, StatusCode::GONE);
    let (s, _) = call(&app, "POST", "/v1/push", None, json!({"handle": handle, "sealed": sealed()})).await;
    assert_eq!(s, StatusCode::GONE);
    assert_eq!(fake.sent.lock().unwrap().len(), 1, "the second push never reached Apple");
}

#[tokio::test]
async fn a_failure_is_reported_and_the_registration_kept() {
    let (app, fake, _) = relay(Default::default()).await;
    let (handle, _) = registered(&app).await;
    *fake.answer.lock().unwrap() = Some(Outcome::Failed(Blame::Provider, "Apple answered 503".into()));
    let (s, v) = call(&app, "POST", "/v1/push", None, json!({"handle": handle, "sealed": sealed()})).await;
    assert_eq!((s, v["message"].as_str()), (StatusCode::BAD_GATEWAY, Some("Apple answered 503")));
    let (s, _) = call(&app, "POST", "/v1/push", None, json!({"handle": handle, "sealed": sealed()})).await;
    assert_eq!(s, StatusCode::ACCEPTED);
}

#[tokio::test]
async fn only_the_phone_changes_or_removes_its_registration() {
    let (app, fake, _) = relay(Default::default()).await;
    let (handle, key) = registered(&app).await;
    let new = "f".repeat(64);
    let path = format!("/v1/devices/{handle}");
    for bearer in [None, Some("wrong")] {
        let (s, _) = call(&app, "PUT", &path, bearer, json!({"token": new})).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        let (s, _) = call(&app, "DELETE", &path, bearer, Value::Null).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
    }
    let (s, _) = call(&app, "PUT", &path, Some(&key), json!({"token": new, "platform": "apns-sandbox"})).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    call(&app, "POST", "/v1/push", None, json!({"handle": handle, "sealed": sealed()})).await;
    {
        let sent = fake.sent.lock().unwrap();
        assert_eq!((sent[0].0.token.as_str(), sent[0].0.platform.as_str()), (new.as_str(), "apns-sandbox"));
    }
    let (s, _) = call(&app, "DELETE", &path, Some(&key), Value::Null).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = call(&app, "POST", "/v1/push", None, json!({"handle": handle, "sealed": sealed()})).await;
    assert_eq!(s, StatusCode::GONE);
}

#[tokio::test]
async fn pushes_are_checked_before_they_go() {
    let (app, fake, _) = relay(Default::default()).await;
    let (handle, _) = registered(&app).await;
    for (body, status) in [
        (json!({"handle": handle, "sealed": "A".repeat(MAX_SEALED + 4)}), StatusCode::PAYLOAD_TOO_LARGE),
        (json!({"handle": handle, "sealed": ""}), StatusCode::PAYLOAD_TOO_LARGE),
        (json!({"handle": handle, "sealed": "not base64!"}), StatusCode::BAD_REQUEST),
        (json!({"handle": handle, "sealed": sealed(), "collapse": "x".repeat(65)}), StatusCode::BAD_REQUEST),
        (json!({"handle": handle, "sealed": sealed(), "title": "readable"}), StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        let (s, _) = call(&app, "POST", "/v1/push", None, body).await;
        assert_eq!(s, status);
    }
    assert!(fake.sent.lock().unwrap().is_empty());
}

#[tokio::test]
async fn pushes_to_one_phone_are_rate_limited() {
    let limits = config::Limits { per_handle_burst: 2, per_handle_per_minute: 1, ..Default::default() };
    let (app, fake, _) = relay(limits).await;
    let (handle, _) = registered(&app).await;
    let (other, _) = registered(&app).await;
    for _ in 0..2 {
        assert_eq!(
            call(&app, "POST", "/v1/push", None, json!({"handle": handle, "sealed": sealed()})).await.0,
            StatusCode::ACCEPTED
        );
    }
    let (s, v) = call(&app, "POST", "/v1/push", None, json!({"handle": handle, "sealed": sealed()})).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::TOO_MANY_REQUESTS, Some("rate_limited")));
    assert_eq!(
        call(&app, "POST", "/v1/push", None, json!({"handle": other, "sealed": sealed()})).await.0,
        StatusCode::ACCEPTED
    );
    assert_eq!(fake.sent.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn registrations_from_one_address_are_rate_limited() {
    let limits = config::Limits { registrations_burst: 1, registrations_per_hour: 1, ..Default::default() };
    let (app, _, _) = relay(limits).await;
    registered(&app).await;
    let (s, _) = call(
        &app,
        "POST",
        "/v1/devices",
        None,
        json!({"app": "ai.example.app", "platform": "apns", "token": APNS_TOKEN}),
    )
    .await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn the_check_sends_a_silent_push_to_each_test_phone() {
    let (app, fake, relay) = relay(Default::default()).await;
    let (handle, _) = registered(&app).await;
    // Set up the check by hand: the config reads it from files.
    let relay = Arc::new(Relay {
        db: relay.db.clone(),
        deliver: Box::new(fake.clone()),
        pushes: limits::Buckets::new(10, 10, Duration::from_secs(60)),
        registrations: limits::Buckets::new(10, 10, Duration::from_secs(60)),
        client_address_header: None,
        check: Some((hash("check-token"), vec![handle])),
        health: Default::default(),
    });
    let app = router(relay);
    assert_eq!(call(&app, "POST", "/v1/check", Some("wrong"), Value::Null).await.0, StatusCode::UNAUTHORIZED);
    let (s, v) = call(&app, "POST", "/v1/check", Some("check-token"), Value::Null).await;
    assert_eq!((s, v["ok"].as_bool()), (StatusCode::OK, Some(true)), "{v}");
    assert!(fake.sent.lock().unwrap()[0].1.sealed.is_none(), "the check's push is silent");

    *fake.answer.lock().unwrap() =
        Some(Outcome::Failed(Blame::Relay, "Apple answered 403 InvalidProviderToken".into()));
    let (s, v) = call(&app, "POST", "/v1/check", Some("check-token"), Value::Null).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(v["results"][0]["error"], "Apple answered 403 InvalidProviderToken");
    // And /healthz says so until a send gets through.
    let (s, v) = call(&app, "GET", "/healthz", None, Value::Null).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    assert_eq!(v["platforms"]["apns"]["refused"], 1);
    call(&app, "POST", "/v1/check", Some("check-token"), Value::Null).await;
    let (s, v) = call(&app, "GET", "/healthz", None, Value::Null).await;
    assert_eq!((s, v["ok"].as_bool()), (StatusCode::OK, Some(true)), "{v}");
    assert_eq!(v["platforms"]["apns"]["sent"], 2);
}

#[tokio::test]
async fn behind_a_proxy_the_rate_limits_count_by_the_header_it_names() {
    let (_, fake, relay) = relay(Default::default()).await;
    let peer = SocketAddr::from(([10, 0, 0, 7], 9));
    let mut headers = HeaderMap::new();
    headers.insert("cf-connecting-ip", "203.0.113.5".parse().unwrap());
    assert_eq!(client(&relay, &headers, peer), "10.0.0.7", "no header named: the connection's address");
    let behind = Relay {
        db: relay.db.clone(),
        deliver: Box::new(fake.clone()),
        pushes: limits::Buckets::new(10, 10, Duration::from_secs(60)),
        registrations: limits::Buckets::new(10, 10, Duration::from_secs(60)),
        client_address_header: Some("CF-Connecting-IP".into()),
        check: None,
        health: Default::default(),
    };
    assert_eq!(client(&behind, &headers, peer), "203.0.113.5");
    assert_eq!(client(&behind, &HeaderMap::new(), peer), "10.0.0.7", "the header missing: the connection's");
}

#[tokio::test]
async fn a_badge_update_goes_silently_and_collapses() {
    let (app, fake, _) = relay(Default::default()).await;
    let (handle, _) = registered(&app).await;
    let (s, v) = call(&app, "POST", "/v1/badge", None, json!({"handle": handle, "sealed": sealed()})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    let sent = fake.sent.lock().unwrap();
    let (_, p) = &sent[0];
    assert!(p.silent && !p.urgent);
    assert_eq!((p.sealed.as_deref(), p.collapse.as_deref()), (Some(sealed().as_str()), Some(BADGE_COLLAPSE)));
}

#[tokio::test]
async fn badge_updates_are_checked_like_pushes() {
    let (app, fake, _) = relay(Default::default()).await;
    let (handle, _) = registered(&app).await;
    let (s, _) = call(&app, "POST", "/v1/badge", None, json!({"handle": "ph_nobody", "sealed": sealed()})).await;
    assert_eq!(s, StatusCode::GONE);
    let (s, _) = call(&app, "POST", "/v1/badge", None, json!({"handle": handle, "sealed": "not base64!"})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // Nothing readable rides beside the sealed note.
    let (s, _) = call(&app, "POST", "/v1/badge", None, json!({"handle": handle, "sealed": sealed(), "count": 3})).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(fake.sent.lock().unwrap().is_empty());
}
