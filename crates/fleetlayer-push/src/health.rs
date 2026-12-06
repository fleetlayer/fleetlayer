//! What `/healthz` says: each platform's sends over the last hour, and whether Apple or Google is refusing the relay
//! itself. A health endpoint that only says the process is up misses the failures that matter here: an expired or
//! revoked key, a Firebase account that lost its rights, Apple or Google unreachable.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::{Blame, Outcome};

/// How far back the counts go.
pub const WINDOW: Duration = Duration::from_secs(3600);
/// The most sends kept per platform: the counts cover the newest this many in the hour.
const KEEP: usize = 2000;
/// How many of a platform's newest sends that didn't fail for one phone's reasons are weighed for "mostly failing".
pub const RECENT: usize = 20;
/// Fewer such sends than this in the hour say nothing either way.
pub const ENOUGH: usize = 5;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Sent,
    Gone,
    Phone,
    Provider,
    Relay,
}

#[derive(Default)]
struct Platform {
    sends: VecDeque<(Instant, Kind)>,
    last_error: Option<(jiff::Timestamp, Instant, String)>,
}

#[derive(Default)]
pub struct Health {
    platforms: BTreeMap<&'static str, Platform>,
}

impl Health {
    /// The platforms the relay pushes to, listed even before their first send.
    pub fn new(platforms: impl IntoIterator<Item = &'static str>) -> Health {
        Health { platforms: platforms.into_iter().map(|p| (p, Platform::default())).collect() }
    }

    pub fn record(&mut self, platform: &str, out: &Outcome, now: Instant) {
        let name = match platform {
            "apns" | "apns-sandbox" => "apns",
            "fcm" => "fcm",
            _ => return,
        };
        let p = self.platforms.entry(name).or_default();
        let kind = match out {
            Outcome::Sent => Kind::Sent,
            Outcome::Gone => Kind::Gone,
            Outcome::Failed(b, m) => {
                p.last_error = Some((jiff::Timestamp::now(), now, m.clone()));
                match b {
                    Blame::Phone => Kind::Phone,
                    Blame::Provider => Kind::Provider,
                    Blame::Relay => Kind::Relay,
                }
            }
        };
        p.sends.push_back((now, kind));
        while p.sends.len() > KEEP || p.sends.front().is_some_and(|(t, _)| now.duration_since(*t) > WINDOW) {
            p.sends.pop_front();
        }
    }

    /// The body `/healthz` answers, and whether it's healthy.
    pub fn report(&mut self, now: Instant) -> (bool, Value) {
        let mut problems = Vec::new();
        let mut platforms = serde_json::Map::new();
        for (name, p) in &mut self.platforms {
            while p.sends.front().is_some_and(|(t, _)| now.duration_since(*t) > WINDOW) {
                p.sends.pop_front();
            }
            let count = |k: Kind| p.sends.iter().filter(|(_, x)| *x == k).count();
            // Refused: Apple or Google turned the relay itself away, and nothing has got through since.
            let refused = p.sends.iter().rev().take_while(|(_, k)| *k != Kind::Sent).any(|(_, k)| *k == Kind::Relay);
            let weighed: Vec<Kind> = p
                .sends
                .iter()
                .rev()
                .map(|(_, k)| *k)
                .filter(|k| matches!(k, Kind::Sent | Kind::Provider | Kind::Relay))
                .take(RECENT)
                .collect();
            let failing = weighed.iter().filter(|k| **k != Kind::Sent).count();
            let mostly_failing = weighed.len() >= ENOUGH && failing * 2 > weighed.len();
            let last = p.last_error.as_ref().filter(|(_, at, _)| now.duration_since(*at) <= WINDOW);
            if refused {
                let why = last.map(|(_, _, m)| m.as_str()).unwrap_or_default();
                problems.push(format!("{name}: the relay's key or account is refused: {why}"));
            } else if mostly_failing {
                problems.push(format!("{name}: {failing} of the last {} sends failed", weighed.len()));
            }
            platforms.insert(
                name.to_string(),
                json!({
                    "sent": count(Kind::Sent),
                    "gone": count(Kind::Gone),
                    "failedPhone": count(Kind::Phone),
                    "failedProvider": count(Kind::Provider),
                    "refused": count(Kind::Relay),
                    "lastError": last.map(|(at, _, m)| json!({"at": at.to_string(), "message": m})),
                }),
            );
        }
        let ok = problems.is_empty();
        (ok, json!({"ok": ok, "problems": problems, "windowSeconds": WINDOW.as_secs(), "platforms": platforms}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed(b: Blame) -> Outcome {
        Outcome::Failed(b, "nope".into())
    }

    #[test]
    fn a_refused_key_fails_until_a_send_gets_through() {
        let t = Instant::now();
        let mut h = Health::new(["apns", "fcm"]);
        assert!(h.report(t).0, "nothing sent yet is healthy");
        h.record("apns", &Outcome::Sent, t);
        h.record("apns-sandbox", &failed(Blame::Relay), t);
        h.record("apns", &Outcome::Gone, t);
        let (ok, v) = h.report(t);
        assert!(!ok, "{v}");
        assert!(v["problems"][0].as_str().unwrap().starts_with("apns: the relay's key or account is refused: nope"));
        assert_eq!(v["platforms"]["apns"]["refused"], 1);
        assert_eq!(v["platforms"]["apns"]["sent"], 1);
        assert_eq!(v["platforms"]["apns"]["lastError"]["message"], "nope");
        assert_eq!(v["platforms"]["fcm"]["sent"], 0, "fcm is listed though unused");
        h.record("apns", &Outcome::Sent, t);
        assert!(h.report(t).0, "a send got through after it: the key works again");
    }

    #[test]
    fn mostly_failing_sends_fail_but_one_phones_troubles_dont() {
        let t = Instant::now();
        let mut h = Health::new(["fcm"]);
        for _ in 0..30 {
            h.record("fcm", &Outcome::Gone, t);
            h.record("fcm", &failed(Blame::Phone), t);
        }
        h.record("fcm", &Outcome::Sent, t);
        assert!(h.report(t).0, "gone tokens and one phone's limits aren't the relay's fault");
        for _ in 0..3 {
            h.record("fcm", &failed(Blame::Provider), t);
        }
        assert!(h.report(t).0, "too few sends to judge (4 of 5)");
        h.record("fcm", &failed(Blame::Provider), t);
        let (ok, v) = h.report(t);
        assert!(!ok && v["problems"][0] == "fcm: 4 of the last 5 sends failed", "{v}");
        for _ in 0..6 {
            h.record("fcm", &Outcome::Sent, t);
        }
        assert!(h.report(t).0, "4 of the last 11: under half");
    }

    #[test]
    fn the_hour_passes() {
        let t = Instant::now();
        let mut h = Health::new(["apns"]);
        h.record("apns", &failed(Blame::Relay), t);
        let later = t + WINDOW + Duration::from_secs(1);
        let (ok, v) = h.report(later);
        assert!(ok, "{v}");
        assert_eq!(v["platforms"]["apns"]["refused"], 0);
        assert!(v["platforms"]["apns"]["lastError"].is_null());
    }
}
