//! Where a request came from (sc-11826): the connection's own address unless the config says proxies are in front,
//! for the per-address limits and the address security events name.

use super::*;

/// The per-address limit takes the address the trusted proxy appended, never one the client wrote: rotating the
/// leftmost X-Forwarded-For entry gets no new budget.
#[test]
fn the_source_is_what_the_trusted_proxy_appended() {
    use axum::http::HeaderMap;
    let peer: Option<std::net::SocketAddr> = Some("10.0.0.9:5000".parse().unwrap());
    let h = |xff: &str| {
        let mut m = HeaderMap::new();
        m.insert("x-forwarded-for", xff.parse().unwrap());
        m
    };
    let s = crate::workload::source;
    assert_eq!(s(&h("1.1.1.1, 203.0.113.7"), peer, 1), "203.0.113.7");
    assert_eq!(s(&h("9.9.9.9, 203.0.113.7"), peer, 1), "203.0.113.7", "a rotated leftmost entry is the same source");
    assert_eq!(s(&h("1.1.1.1, 203.0.113.7, 10.1.1.1"), peer, 2), "203.0.113.7", "two proxies");
    assert_eq!(s(&h("203.0.113.7"), peer, 2), "10.0.0.9", "fewer hops than proxies: the connection");
    assert_eq!(s(&h("1.1.1.1"), peer, 0), "10.0.0.9", "no proxy: the connection, whatever the header says");
    assert_eq!(s(&HeaderMap::new(), None, 1), "unknown");
}

/// With no proxy said to be in front, a client's own X-Forwarded-For chooses nothing: each forged entry is the same
/// connection, so a flood of enrolments meets the per-address limit (hosted audit, sc-11826).
#[test]
fn no_proxy_is_trusted_unless_the_config_says() {
    use axum::http::HeaderMap;
    let dir = tempfile::tempdir().unwrap();
    let w = crate::workload::Workload::open(dir.path(), vec![]).unwrap();
    assert_eq!(w.trusted_proxies, 0);
    let peer: Option<std::net::SocketAddr> = Some("198.51.100.4:5000".parse().unwrap());
    for forged in ["1.1.1.1", "2.2.2.2", "3.3.3.3"] {
        let mut h = HeaderMap::new();
        h.insert("x-forwarded-for", forged.parse().unwrap());
        assert_eq!(crate::workload::source(&h, peer, w.trusted_proxies), "198.51.100.4", "{forged}");
    }
}

/// A security event names the connection's own address when nothing is said to be in front, whatever X-Forwarded-For
/// the client wrote, with or without a `workload:` section (hosted audit on #272, sc-11826).
#[tokio::test]
async fn a_security_event_names_the_connections_address_not_a_forged_one() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let a = app(dir.path(), &control);
    assert!(a.workload.is_none() && a.settings.trusted_proxies == 0);
    let mut key = SoftPasskey::new(true);
    let cookie = register(&a, &mut key).await;
    let req = Request::builder()
        .method("POST")
        .uri("/logout/everywhere")
        .header(header::COOKIE, &cookie)
        .header(header::ORIGIN, ORIGIN)
        .header("x-forwarded-for", "6.6.6.6")
        .extension(axum::extract::ConnectInfo::<std::net::SocketAddr>("198.51.100.4:5000".parse().unwrap()))
        .body(Body::empty())
        .unwrap();
    let resp = web::router(a.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let events = seen.lock().unwrap().events.clone();
    assert!(events.contains(&"ip:signed_out 198.51.100.4".to_string()), "{events:?}");
    assert!(!events.iter().any(|e| e.contains("6.6.6.6")), "{events:?}");
}
