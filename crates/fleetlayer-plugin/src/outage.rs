//! Reads of the control plane that fail for a while (sc-11863). A plane restarting is gone for half a minute or so (a
//! single replica's rollout), so a plugin that reads it on a timer retries soon after a failure rather than at its next
//! regular read, and calls it a problem (failing its health, which alerts) only once reads have failed for longer than
//! a restart takes. A refusal (the plane up, turning the token down) is no restart: it's a problem at once
//! ([`Outage::refused`], sc-11879).

use std::time::{Duration, Instant};

/// How long reads may fail before it's a problem: longer than a plane's restart, which the node's own link also waits
/// out (it reconnects within 45 seconds).
pub const PROBLEM_AFTER: Duration = Duration::from_secs(90);

/// The first retry after a failure; each later one waits twice as long, up to [`RETRY_MAX`].
pub const RETRY_FIRST: Duration = Duration::from_secs(5);
pub const RETRY_MAX: Duration = Duration::from_secs(30);

/// Whether reads are failing: since when, how many times in a row, the last error, and whether it was a refusal.
#[derive(Debug, Default, Clone)]
pub struct Outage {
    failing: Option<(Instant, u32, String)>,
    refused: bool,
}

impl Outage {
    /// A read answered: whatever failed before is over.
    pub fn ok(&mut self) {
        self.failing = None;
        self.refused = false;
    }

    /// A read failed with `error`: the plane unreachable or failing (a connection error, a 5xx), as while it restarts.
    pub fn failed(&mut self, error: impl Into<String>) {
        let (since, n) = self.failing.as_ref().map_or((Instant::now(), 0), |(s, n, _)| (*s, *n));
        self.failing = Some((since, n.saturating_add(1), error.into()));
        self.refused = false;
    }

    /// A read the plane refused (401, 403): it's up and turned the token down, which waiting won't fix, so it's a
    /// problem at once. Retried as soon as a failure, in case the token is given its rights back.
    pub fn refused(&mut self, error: impl Into<String>) {
        self.failed(error);
        self.refused = true;
    }

    /// How long reads have failed, None while they answer.
    pub fn failing_for(&self) -> Option<Duration> {
        self.failing.as_ref().map(|(s, _, _)| s.elapsed())
    }

    /// How long to wait before the next read: `normal` while reads answer, and soon after a failure (5 seconds,
    /// doubling to 30), never later than `normal`.
    pub fn next_read(&self, normal: Duration) -> Duration {
        match &self.failing {
            None => normal,
            Some((_, n, _)) => {
                let backoff = RETRY_FIRST.saturating_mul(1 << n.saturating_sub(1).min(8)).min(RETRY_MAX);
                backoff.min(normal)
            }
        }
    }

    /// The last error, once reads have failed for at least `after` (at least [`PROBLEM_AFTER`] is right for a plane
    /// that restarts) or at once when the last was a refusal, with how long they have.
    pub fn problem(&self, after: Duration) -> Option<(&str, Duration)> {
        let (since, _, e) = self.failing.as_ref()?;
        let failing_for = since.elapsed();
        (self.refused || failing_for >= after).then_some((e.as_str(), failing_for))
    }

    #[doc(hidden)]
    pub fn failed_since_for_test(&mut self, error: &str, ago: Duration) {
        let since = Instant::now().checked_sub(ago).unwrap_or_else(Instant::now);
        self.failing = Some((since, 1, error.into()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_is_retried_soon_and_backs_off() {
        let mut o = Outage::default();
        let normal = Duration::from_secs(300);
        assert_eq!(o.next_read(normal), normal);
        let waits: Vec<u64> = (0..5)
            .map(|_| {
                o.failed("503");
                o.next_read(normal).as_secs()
            })
            .collect();
        assert_eq!(waits, [5, 10, 20, 30, 30]);
        assert_eq!(o.next_read(Duration::from_secs(10)).as_secs(), 10, "never later than the normal read");
        o.ok();
        assert_eq!(o.next_read(normal), normal);
    }

    /// A plane down for 30 seconds: reads retried every few seconds answer again long before it's a problem. Down for
    /// three minutes, it is one.
    #[test]
    fn a_restart_is_no_problem_and_a_long_outage_is() {
        let mut o = Outage::default();
        o.failed("503 Service Unavailable");
        assert!(o.problem(PROBLEM_AFTER).is_none(), "a fresh failure isn't a problem");
        // Retries in a 30-second restart: 5 + 10 + 20 seconds, the third answering.
        let retries: u64 = [5u64, 10, 20].iter().sum();
        assert!(retries < PROBLEM_AFTER.as_secs(), "answered within the grace");
        o.ok();
        assert!(o.problem(PROBLEM_AFTER).is_none() && o.failing_for().is_none());

        o.failed_since_for_test("503 Service Unavailable", Duration::from_secs(180));
        o.failed("503 Service Unavailable");
        let (e, for_) = o.problem(PROBLEM_AFTER).expect("three minutes down is a problem");
        assert_eq!(e, "503 Service Unavailable");
        assert!(for_ >= Duration::from_secs(180));
    }

    /// A refusal is a problem at once; a restart that follows it waits its grace again, and an answer clears both.
    #[test]
    fn a_refusal_is_a_problem_at_once() {
        let mut o = Outage::default();
        o.refused("403 Forbidden: the token can't read the fleet");
        assert_eq!(o.problem(PROBLEM_AFTER).map(|p| p.0), Some("403 Forbidden: the token can't read the fleet"));
        assert_eq!(o.next_read(Duration::from_secs(300)), RETRY_FIRST);
        o.ok();
        o.failed("503 Service Unavailable");
        assert!(o.problem(PROBLEM_AFTER).is_none(), "a restart isn't a refusal");
        o.refused("401 Unauthorized");
        o.ok();
        assert!(o.problem(PROBLEM_AFTER).is_none());
    }
}
