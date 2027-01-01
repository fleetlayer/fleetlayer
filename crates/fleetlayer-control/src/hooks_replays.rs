//! Standard Webhooks deliveries already taken, by `webhook-id` (sc-12459). A delivery's signature verifies while its
//! timestamp is within five minutes of our clock either way, so one someone captured could be sent again inside that
//! time; the spec asks receivers to drop a `webhook-id` they've seen. Kept in memory for twice the tolerance: a
//! delivery stamped T arrives at R with T ≤ R + 300 and verifies until T + 300 ≤ R + 600, so however far the sender's
//! clock runs ahead, its signature stops verifying before its id is forgotten.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

/// How long an id is kept after it first arrived: twice the signature's tolerance.
pub const WINDOW: Duration = Duration::from_secs(2 * 300);
/// Ids kept at most, across endpoints, so a flood can't grow it without bound; past it the oldest go first.
const MAX_IDS: usize = 50_000;

type Key = (String, String);

#[derive(Default)]
pub struct Seen(std::sync::Mutex<Ids>);

#[derive(Default)]
pub struct Ids {
    at: HashMap<Key, Instant>,
    /// The same ids in the order they came, so the expired ones go from the front.
    order: VecDeque<(Instant, Key)>,
}

impl Seen {
    /// Whether `id` was taken on `endpoint` in the window. If it wasn't, it is now.
    pub fn repeat(&self, endpoint: &str, id: &str, now: Instant) -> bool {
        let mut ids = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let Ids { at, order } = &mut *ids;
        while let Some((t, key)) = order.front() {
            if now.duration_since(*t) < WINDOW && order.len() < MAX_IDS {
                break;
            }
            // A key forgotten and taken again has a newer time in `at`: only its own entry removes it.
            if at.get(key) == Some(t) {
                at.remove(key);
            }
            order.pop_front();
        }
        let key = (endpoint.to_string(), id.to_string());
        if at.contains_key(&key) {
            return true;
        }
        at.insert(key.clone(), now);
        order.push_back((now, key));
        false
    }

    /// A delivery refused after all (a 503 the sender retries): its retry must be taken.
    pub fn forget(&self, endpoint: &str, id: &str) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).at.remove(&(endpoint.to_string(), id.to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_is_a_repeat_on_its_endpoint_for_twice_the_tolerance() {
        let s = Seen::default();
        let t = Instant::now();
        assert!(!s.repeat("e1", "msg_1", t));
        // Stamped five minutes ahead of our clock, it still verifies at t + 599: still a repeat (hosted audit, #716).
        assert!(s.repeat("e1", "msg_1", t + Duration::from_secs(599)));
        assert!(!s.repeat("e2", "msg_1", t), "another endpoint's id is its own");
        assert!(!s.repeat("e1", "msg_1", t + WINDOW), "past the window its signature no longer verifies");
        s.forget("e1", "msg_1");
        assert!(!s.repeat("e1", "msg_1", t + WINDOW), "forgotten after a refusal");
        // Forgotten and taken again: the old entry's expiry doesn't take the new one with it.
        let s = Seen::default();
        assert!(!s.repeat("e1", "a", t));
        s.forget("e1", "a");
        assert!(!s.repeat("e1", "a", t + Duration::from_secs(500)));
        assert!(s.repeat("e1", "a", t + Duration::from_secs(700)), "kept from its second arrival");
    }
}
