//! New-name refusals over the last hour, by reason, for `/healthz` (sc-12237): what an uptime check alerts on when
//! someone hammers `POST /v1/names`, with no log alerting or metrics needed. Kept per minute, at most an hour's worth, so
//! a flood costs no memory.

use std::collections::VecDeque;

/// Why a claim was refused.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Reason {
    /// The address has claimed its names for today.
    DailyLimit,
    /// The relay has given out this week's new names.
    WeekFull,
    /// The key's name is blocked.
    BlockedKey,
    /// The address is blocked.
    BlockedClient,
}

#[derive(Default)]
pub(crate) struct Refusals {
    /// (minute, counts by reason), oldest first.
    minutes: VecDeque<(i64, [u32; 4])>,
}

impl Refusals {
    pub(crate) fn add(&mut self, reason: Reason, now: i64) {
        let minute = now.div_euclid(60);
        if self.minutes.back().is_none_or(|(m, _)| *m != minute) {
            self.minutes.push_back((minute, [0; 4]));
        }
        self.prune(now);
        if let Some((_, counts)) = self.minutes.back_mut() {
            counts[reason as usize] = counts[reason as usize].saturating_add(1);
        }
    }

    fn prune(&mut self, now: i64) {
        let oldest = now.div_euclid(60) - 59;
        while self.minutes.front().is_some_and(|(m, _)| *m < oldest) {
            self.minutes.pop_front();
        }
    }

    /// The last hour's counts, as `/healthz` shows them.
    pub(crate) fn last_hour(&mut self, now: i64) -> serde_json::Value {
        self.prune(now);
        let mut sum = [0u32; 4];
        for (_, counts) in &self.minutes {
            for (s, c) in sum.iter_mut().zip(counts) {
                *s = s.saturating_add(*c);
            }
        }
        serde_json::json!({
            "dailyLimit": sum[Reason::DailyLimit as usize],
            "weekFull": sum[Reason::WeekFull as usize],
            "blockedKey": sum[Reason::BlockedKey as usize],
            "blockedClient": sum[Reason::BlockedClient as usize],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_hour_of_refusals_by_reason_then_they_age_out() {
        let mut r = Refusals::default();
        let t = 1_800_000_000;
        r.add(Reason::DailyLimit, t);
        r.add(Reason::DailyLimit, t + 1);
        r.add(Reason::WeekFull, t + 600);
        r.add(Reason::BlockedClient, t + 3000);
        let h = r.last_hour(t + 3000);
        assert_eq!(
            (h["dailyLimit"].as_u64(), h["weekFull"].as_u64(), h["blockedClient"].as_u64()),
            (Some(2), Some(1), Some(1))
        );
        assert_eq!(h["blockedKey"], 0);
        // An hour on, the first two have gone; the rest are still within the hour.
        let h = r.last_hour(t + 3700);
        assert_eq!((h["dailyLimit"].as_u64(), h["weekFull"].as_u64()), (Some(0), Some(1)));
        assert!(r.minutes.len() <= 60);
        let h = r.last_hour(t + 10_000);
        assert_eq!(h, serde_json::json!({"dailyLimit": 0, "weekFull": 0, "blockedKey": 0, "blockedClient": 0}));
    }
}
