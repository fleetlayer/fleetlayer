//! The overflow account (`docs/usage.md`, "An overflow account"): one Claude account the person nominates on the hub,
//! with extra usage enabled, that sessions use only once every other account is spent. The hub decides for the whole
//! fleet from its own polls and publishes `claude.overflow`; every node's coordinator holds the account back from its
//! rotators (shown as `isRetiring`, which the rotator never moves to and moves off) until the hub releases it.
//!
//! The marks are the rotator's own: an account is spent at 98% of its week or 90% of a 5-hour window, and has room
//! again once it's 3 points below (its `RETURN_MARGIN`), so the decision never flaps on a point's rounding.

use crate::coordinator::model::{Ms, Reading, UsageWindow};

pub const KIND: &str = "claude.overflow";
/// The control plane's reading, one per node keyed by its name: which of its sessions the person chose to carry on on
/// the overflow account (`{all, sessions: [session ID]}`; sc-12809). A session not in it never uses the account.
pub const SESSIONS_KIND: &str = "claude.overflow_sessions";
/// The source the control plane publishes its own readings as.
pub const SESSIONS_SOURCE: &str = "control-plane";
const LEAVE_FIVE_HOUR: f64 = 90.0;
const LEAVE_SEVEN_DAY: f64 = 98.0;
const RETURN_MARGIN: f64 = 3.0;

/// A window's figure now: 0 once its reset has passed.
fn pct(w: Option<&UsageWindow>, now: Ms) -> f64 {
    let Some(w) = w else { return 0.0 };
    let reset = w.resets_at.as_deref().and_then(|r| r.parse::<jiff::Timestamp>().ok()).map(|t| t.as_millisecond());
    if reset.is_some_and(|r| r <= now) { 0.0 } else { w.pct }
}

fn over(r: &Reading, now: Ms, margin: f64) -> bool {
    pct(r.five_hour.as_ref(), now) >= LEAVE_FIVE_HOUR - margin
        || pct(r.seven_day.as_ref(), now) >= LEAVE_SEVEN_DAY - margin
}

/// Whether the overflow account is released, from the other signed-in accounts' readings (None: not read yet, which
/// counts as room) and whether it was released: released once every other is spent, held back again once any has
/// room.
pub fn released(others: &[Option<&Reading>], was: bool, now: Ms) -> bool {
    if was {
        // Held back again once any other is clear of its nearly-spent mark.
        !others.iter().any(|r| r.is_none_or(|r| !over(r, now, RETURN_MARGIN)))
    } else {
        others.iter().all(|r| r.is_some_and(|r| over(r, now, 0.0)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(week: f64, five: Option<f64>) -> Reading {
        Reading {
            five_hour: five.map(|p| UsageWindow { pct: p, resets_at: None }),
            seven_day: Some(UsageWindow { pct: week, resets_at: None }),
            models: None,
            at: 0,
        }
    }

    #[test]
    fn released_once_every_other_is_spent_and_held_back_once_one_has_room() {
        let (a, b) = (r(98.0, None), r(99.0, None));
        assert!(released(&[Some(&a), Some(&b)], false, 0));
        let c = r(97.0, None);
        assert!(!released(&[Some(&a), Some(&c)], false, 0), "one still has room");
        // Released: a point of rounding doesn't take it back; a reset does.
        assert!(released(&[Some(&a), Some(&c)], true, 0));
        let reset = r(0.0, None);
        assert!(!released(&[Some(&a), Some(&reset)], true, 0));
        // A 5-hour window at 90% spends an account too.
        let five = r(10.0, Some(91.0));
        assert!(released(&[Some(&five), Some(&a)], false, 0));
        // An account not read yet counts as room; no other account at all releases it (it's all there is).
        assert!(!released(&[None, Some(&a)], false, 0));
        assert!(released(&[], false, 0));
    }

    #[test]
    fn a_window_past_its_reset_counts_as_empty() {
        let mut w = r(99.0, None);
        w.seven_day.as_mut().unwrap().resets_at = Some("2026-12-01T00:00:00Z".into());
        let now = "2026-12-01T01:00:00Z".parse::<jiff::Timestamp>().unwrap().as_millisecond();
        assert!(!released(&[Some(&w)], false, now));
    }
}
