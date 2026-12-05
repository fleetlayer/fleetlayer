//! Token buckets in memory, by key (a handle's hash, a client's address). A restart forgets them, which only ever lets
//! a little more through.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub struct Buckets {
    burst: f64,
    per_sec: f64,
    held: Mutex<HashMap<String, (f64, Instant)>>,
}

impl Buckets {
    pub fn new(burst: u32, per: u32, window: Duration) -> Buckets {
        Buckets { burst: burst.max(1) as f64, per_sec: per as f64 / window.as_secs_f64(), held: Mutex::default() }
    }

    /// Take one for `key`: `Ok` if there was one, else how long until there is.
    pub fn take(&self, key: &str) -> Result<(), Duration> {
        self.take_at(key, Instant::now())
    }

    fn take_at(&self, key: &str, now: Instant) -> Result<(), Duration> {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        if held.len() > 100_000 {
            // Forget the full ones: a full bucket and a missing one behave the same.
            let (burst, per_sec) = (self.burst, self.per_sec);
            held.retain(|_, (n, at)| *n + now.duration_since(*at).as_secs_f64() * per_sec < burst);
        }
        let (n, at) = held.entry(key.to_string()).or_insert((self.burst, now));
        *n = (*n + now.duration_since(*at).as_secs_f64() * self.per_sec).min(self.burst);
        *at = now;
        if *n >= 1.0 {
            *n -= 1.0;
            Ok(())
        } else if self.per_sec > 0.0 {
            Err(Duration::from_secs_f64((1.0 - *n) / self.per_sec))
        } else {
            Err(Duration::from_secs(3600))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_burst_then_the_rate() {
        let b = Buckets::new(2, 60, Duration::from_secs(60));
        let t = Instant::now();
        assert!(b.take_at("a", t).is_ok());
        assert!(b.take_at("a", t).is_ok());
        let wait = b.take_at("a", t).unwrap_err();
        assert!(wait <= Duration::from_secs(1) && wait > Duration::ZERO);
        assert!(b.take_at("b", t).is_ok(), "each key has its own bucket");
        assert!(b.take_at("a", t + Duration::from_secs(1)).is_ok());
    }
}
