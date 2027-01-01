//! Standard Webhooks deliveries already taken, by `webhook-id` (sc-12459). The signature's timestamp is good for five
//! minutes, so a signed delivery someone captured could be sent again inside that window; the spec asks receivers to
//! drop a `webhook-id` they've seen. Kept in memory for the window alone: past it, the timestamp check refuses the
//! replay anyway.

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// As long as a delivery's signature stays good.
pub const WINDOW: Duration = Duration::from_secs(300);
/// Ids kept at most, across endpoints, so a flood can't grow it without bound; past it the oldest go first.
const MAX_IDS: usize = 50_000;

#[derive(Default)]
pub struct Seen(std::sync::Mutex<HashMap<(String, String), Instant>>);

impl Seen {
    /// Whether `id` was taken on `endpoint` in the last five minutes. If it wasn't, it is now.
    pub fn repeat(&self, endpoint: &str, id: &str, now: Instant) -> bool {
        let mut seen = self.0.lock().unwrap_or_else(|e| e.into_inner());
        seen.retain(|_, at| now.duration_since(*at) < WINDOW);
        let key = (endpoint.to_string(), id.to_string());
        if seen.contains_key(&key) {
            return true;
        }
        if seen.len() >= MAX_IDS
            && let Some(oldest) = seen.iter().min_by_key(|(_, at)| **at).map(|(k, _)| k.clone())
        {
            seen.remove(&oldest);
        }
        seen.insert(key, now);
        false
    }

    /// A delivery refused after all (a 503 the sender retries): its retry must be taken.
    pub fn forget(&self, endpoint: &str, id: &str) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(&(endpoint.to_string(), id.to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_is_a_repeat_on_its_endpoint_for_five_minutes() {
        let s = Seen::default();
        let t = Instant::now();
        assert!(!s.repeat("e1", "msg_1", t));
        assert!(s.repeat("e1", "msg_1", t + Duration::from_secs(299)));
        assert!(!s.repeat("e2", "msg_1", t), "another endpoint's id is its own");
        assert!(!s.repeat("e1", "msg_1", t + WINDOW), "past the window the timestamp check refuses it");
        s.forget("e1", "msg_1");
        assert!(!s.repeat("e1", "msg_1", t + WINDOW), "forgotten after a refusal");
    }
}
