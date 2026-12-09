//! Each page's `Server-Timing` header, and a log line for a slow one.

use std::time::{Duration, Instant};

use axum::response::Response;

/// Where a page's time went, marked as it's made.
pub(super) struct Timing {
    started: Instant,
    /// Signing the viewer in, and what they may do.
    pub signed_in: Duration,
    /// Finding their snapshot, and how ([`crate::model::Found`]).
    pub snapshot: Duration,
    pub found: Option<crate::model::Found>,
    /// The page's own reads before it's drawn (events, readings, endpoints, lease claims).
    pub reads: Duration,
}

impl Timing {
    pub fn start() -> Timing {
        Timing {
            started: Instant::now(),
            signed_in: Duration::ZERO,
            snapshot: Duration::ZERO,
            found: None,
            reads: Duration::ZERO,
        }
    }

    /// Time since the start not yet put down to a step.
    pub fn since_last(&self) -> Duration {
        self.started.elapsed().saturating_sub(self.signed_in + self.snapshot + self.reads)
    }

    /// The page's `Server-Timing` header (a browser's developer tools show it): signing in, the snapshot (`desc`:
    /// fresh, a stale one shown while a new one is read in the background, or read for this page), the page's own
    /// reads, drawing it (with any reads made while drawing: Services, People) and the whole request. A page slower
    /// than [`SLOW_PAGE`] is logged with its path.
    pub fn finish(&self, r: &mut Response, path: &str) {
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        let total = self.started.elapsed();
        let value = format!(
            "auth;dur={:.1}, snapshot;desc={};dur={:.1}, reads;dur={:.1}, draw;dur={:.1}, total;dur={:.1}",
            ms(self.signed_in),
            self.found.map_or("none", crate::model::Found::word),
            ms(self.snapshot),
            ms(self.reads),
            ms(self.since_last()),
            ms(total)
        );
        if total > SLOW_PAGE {
            tracing::info!(path, timing = %value, "a slow page");
        }
        if let Ok(v) = axum::http::HeaderValue::from_str(&value) {
            r.headers_mut().insert("server-timing", v);
        }
    }
}

/// A page slower than this is logged with its timings.
const SLOW_PAGE: Duration = Duration::from_millis(500);
