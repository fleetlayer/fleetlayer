//! The public demo (`demo --public`): a per-address limit on requests, and a visitor cookie that binds notices to the
//! browser that caused them.

use std::net::{IpAddr, SocketAddr};

use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;

use super::{St, cookie, simple};
use crate::auth;

/// The public demo's visitor cookie: a random ID that binds notices to the browser that caused them.
pub(super) const VISITOR_COOKIE: &str = "demo_visitor";

/// Requests one address may make per minute to the public demo (a page is about four: the page, its stylesheet,
/// script and icons). Cloudflare limits it first; this holds without it.
pub(super) const PUBLIC_PER_MINUTE: usize = 240;

/// The public demo's state: requests per address in the current minute, cleared each minute.
#[derive(Default)]
pub struct Public {
    window: std::sync::Mutex<(Option<std::time::Instant>, std::collections::HashMap<IpAddr, usize>)>,
}

impl Public {
    /// Count a request from `ip`; false once it's over the limit for this minute.
    fn allow(&self, ip: IpAddr) -> bool {
        let mut w = self.window.lock().unwrap_or_else(|e| e.into_inner());
        if w.0.is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(60)) {
            *w = (Some(std::time::Instant::now()), Default::default());
        }
        let n = w.1.entry(ip).or_default();
        *n += 1;
        *n <= PUBLIC_PER_MINUTE
    }
}

/// The public demo's layer: the per-address limit (the visitor's address from Cloudflare's `CF-Connecting-IP`, else
/// the connection's), and a visitor cookie for a browser that has none.
pub(super) async fn public_layer(
    State(app): St,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let Some(p) = &app.public else { return next.run(req).await };
    let peer = req.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip());
    let ip = req
        .headers()
        .get("cf-connecting-ip")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse().ok())
        .or(peer)
        .unwrap_or(IpAddr::from([0, 0, 0, 0]));
    if req.uri().path() != "/healthz" && !p.allow(ip) {
        let mut r = simple(
            StatusCode::TOO_MANY_REQUESTS,
            "Slow down",
            "<p>That's a lot of pages in a minute. Wait a moment, then reload.</p>",
        );
        r.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from_static("60"));
        return r;
    }
    let has = cookie(req.headers(), VISITOR_COOKIE).is_some();
    let mut res = next.run(req).await;
    if !has {
        let c = format!("{VISITOR_COOKIE}={}; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=86400", auth::new_id());
        if let Ok(v) = HeaderValue::from_str(&c) {
            res.headers_mut().append(header::SET_COOKIE, v);
        }
    }
    res
}
