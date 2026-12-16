//! The control plane's own CPU use, for `/healthz`: its share of one core over the last half hour, from its user and
//! system time in `/proc/self/stat`. A plane that keeps a core busy is degraded, so an uptime check warns. It ran at
//! 75 to 225% of a core for a week on full-table scans before anyone saw it (sc-13078).

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// How often the time used is sampled.
const EVERY: Duration = Duration::from_secs(60);
/// The span the share is averaged over: long enough that a burst (a start, a big sync) isn't a problem.
const SPAN: Duration = Duration::from_secs(30 * 60);
/// At this share of one core, averaged over `SPAN`, `/healthz` reports degraded. Idle between events, the plane
/// needs a few percent.
const WARN_AT: f64 = 0.8;
/// Clock ticks per second in `/proc`'s times: Linux's USER_HZ, 100 on every architecture it reports to userspace.
const TICKS: f64 = 100.0;

static SAMPLES: Mutex<VecDeque<(Instant, u64)>> = Mutex::new(VecDeque::new());

/// User plus system time in clock ticks, from `/proc/self/stat`. The command name in brackets may hold spaces, so the
/// fields are counted from after its closing bracket: there, utime and stime are the 12th and 13th.
fn ticks(stat: &str) -> Option<u64> {
    let rest = &stat[stat.rfind(')')? + 1..];
    let f: Vec<&str> = rest.split_whitespace().collect();
    Some(f.get(11)?.parse::<u64>().ok()? + f.get(12)?.parse::<u64>().ok()?)
}

/// Sample every minute while the server runs.
pub async fn run() {
    loop {
        if let Some(t) = std::fs::read_to_string("/proc/self/stat").ok().and_then(|s| ticks(&s)) {
            record(Instant::now(), t);
        }
        tokio::time::sleep(EVERY).await;
    }
}

fn record(at: Instant, ticks: u64) {
    let mut s = SAMPLES.lock().unwrap_or_else(|e| e.into_inner());
    s.push_back((at, ticks));
    // One sample older than the span stays, as the start of the average.
    while s.len() > 2 && s.get(1).is_some_and(|(t, _)| at.duration_since(*t) >= SPAN) {
        s.pop_front();
    }
}

/// The share of one core used between the oldest and newest samples, once they're `SPAN` apart.
fn share(s: &VecDeque<(Instant, u64)>) -> Option<f64> {
    let ((t0, c0), (t1, c1)) = (s.front()?, s.back()?);
    let secs = t1.duration_since(*t0).as_secs_f64();
    (secs >= SPAN.as_secs_f64()).then(|| c1.saturating_sub(*c0) as f64 / TICKS / secs)
}

fn assess(share: Option<f64>) -> (Value, Option<String>) {
    let problem = share.filter(|s| *s >= WARN_AT).map(|s| {
        format!(
            "cpu: the control plane used {}% of a core over the last {} minutes (over {}%): something keeps it busy, \
             most likely a slow database query run often",
            (s * 100.0).round() as u64,
            SPAN.as_secs() / 60,
            (WARN_AT * 100.0) as u64
        )
    });
    (json!({"share": share.map(|s| (s * 1000.0).round() / 1000.0)}), problem)
}

/// What `/healthz` shows (`{share}`: of one core over the last half hour, null until there's half an hour of samples)
/// and a problem while it's high.
pub fn now() -> (Value, Option<String>) {
    assess(share(&SAMPLES.lock().unwrap_or_else(|e| e.into_inner())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticks_count_from_after_the_name() {
        // A name with a space and a bracket in it; utime 4500 and stime 500.
        let stat = "42 (fleetlayer (x) c) S 1 42 42 0 -1 4194560 100 0 0 0 4500 500 0 0 20 0 12 0 100 0";
        assert_eq!(ticks(stat), Some(5000));
        assert_eq!(ticks("garbage"), None);
    }

    #[test]
    fn a_busy_half_hour_is_degraded_and_a_quiet_one_is_not() {
        let t0 = Instant::now();
        let half = |c: u64| VecDeque::from([(t0, 0), (t0 + SPAN, c)]);
        // 1,800 seconds at 140% of a core is 252,000 ticks.
        let (v, problem) = assess(share(&half(252_000)));
        assert_eq!(v["share"], json!(1.4));
        assert!(problem.is_some_and(|p| p.starts_with("cpu: the control plane used 140% of a core")));
        assert_eq!(assess(share(&half(9_000))).1, None, "5% is fine");
        // Under half an hour of samples there's no figure yet.
        assert_eq!(share(&VecDeque::from([(t0, 0), (t0 + EVERY, 100)])), None);
    }
}
