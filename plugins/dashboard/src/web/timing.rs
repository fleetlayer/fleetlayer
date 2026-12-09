//! Each page's `Server-Timing` header, and a log line for a slow one.

use axum::response::Response;

/// How long a page took, in its `Server-Timing` header (a browser's developer tools show it): signing the viewer in,
/// finding their snapshot (`desc` says whether it was fresh, a stale one shown while a new one is read in the
/// background, or read for this page) and the whole request. A slow one is logged too.
pub(super) fn server_timing(
    r: &mut Response,
    signed_in: std::time::Duration,
    found: crate::model::Found,
    read: std::time::Duration,
    total: std::time::Duration,
) {
    let ms = |d: std::time::Duration| d.as_secs_f64() * 1000.0;
    let value = format!(
        "auth;dur={:.1}, snapshot;desc={};dur={:.1}, total;dur={:.1}",
        ms(signed_in),
        found.word(),
        ms(read),
        ms(total)
    );
    if total > SLOW_PAGE {
        tracing::info!(timing = %value, "a slow page");
    }
    if let Ok(v) = axum::http::HeaderValue::from_str(&value) {
        r.headers_mut().insert("server-timing", v);
    }
}

/// A page slower than this is logged with its timings.
const SLOW_PAGE: std::time::Duration = std::time::Duration::from_millis(500);
