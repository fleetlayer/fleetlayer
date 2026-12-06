//! Whether a node has room for one more session (`capacity:` in node.yaml, `docs/guides/day-to-day.md`): a cap on its
//! sessions, and a memory floor read from its machine's `capacity.host` reading (`docs/plugins/capacity.md`). The node
//! reports its limits in `link/hello`; the control plane decides with them before a start, a resume or a handoff onto
//! that node, and names the nodes that have room in its refusal.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// The keys [`Limits`] has, as they're spelled on the wire.
const KNOWN: &[&str] = &["maxSessions", "maxSwap", "maxSwapRate", "memoryPressure", "idleAfter"];

/// Limits as a node sends them in `link/hello`, which may come from a newer build: a key this build doesn't know (a
/// limit it can't apply) is dropped rather than refusing the node's hello. node.yaml's `capacity:` stays strict, so a
/// typo there is still caught.
pub fn from_wire<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Limits>, D::Error> {
    use serde::de::Error;
    match Option::<Value>::deserialize(d)? {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(mut m)) => {
            m.retain(|k, _| KNOWN.contains(&k.as_str()));
            serde_json::from_value(Value::Object(m)).map(Some).map_err(D::Error::custom)
        }
        Some(other) => Err(D::Error::custom(format!("capacity isn't an object: {other}"))),
    }
}

/// A node's limits, all off unless set.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Limits {
    /// At most this many sessions on the node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_sessions: Option<u32>,
    /// No new session while the machine has more than this many bytes in swap. It lags: macOS frees swap only as its
    /// pages are touched again, so it stays high long after the pressure is gone (`max_swap_rate` doesn't).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_swap: Option<u64>,
    /// No new session while the machine swaps out more than this many bytes a second, over about the last minute.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_swap_rate: Option<u64>,
    /// No new session while the machine's memory pressure is this or worse: `warn` or `critical`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_pressure: Option<String>,
    /// Seconds with nothing working or waiting on a person before a `node.idle` event (for whoever pauses the box).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_after: Option<u64>,
}

impl Limits {
    pub fn is_empty(&self) -> bool {
        self.max_sessions.is_none()
            && self.max_swap.is_none()
            && self.max_swap_rate.is_none()
            && self.memory_pressure.is_none()
            && self.idle_after.is_none()
    }

    /// Whether any limit reads the machine's capacity reading.
    pub fn reads_memory(&self) -> bool {
        self.max_swap.is_some() || self.max_swap_rate.is_some() || self.memory_pressure.is_some()
    }

    /// Checked as node.yaml's `capacity:` is read.
    pub fn check(&self) -> Result<(), String> {
        if self.max_sessions == Some(0) {
            return Err("capacity.max_sessions: at least 1 (leave it out for no cap)".into());
        }
        if let Some(p) = &self.memory_pressure
            && !matches!(p.as_str(), "warn" | "critical")
        {
            return Err(format!("capacity.memory_pressure: warn or critical, not '{p}'"));
        }
        if self.idle_after.is_some_and(|s| s < 60) {
            return Err("capacity.idle_after: a minute or more (5m, 1h)".into());
        }
        Ok(())
    }
}

/// `8G`, `512M`, `1.5GB`, `2T` (powers of 1024); a bare number is bytes.
pub fn parse_size(s: &str) -> Result<u64, String> {
    let t = s.trim();
    let t = t.strip_suffix(['B', 'b']).filter(|r| r.ends_with(|c: char| c.is_ascii_alphabetic())).unwrap_or(t);
    let (num, mult) = match t.chars().last() {
        Some('K' | 'k') => (&t[..t.len() - 1], 1u64 << 10),
        Some('M' | 'm') => (&t[..t.len() - 1], 1 << 20),
        Some('G' | 'g') => (&t[..t.len() - 1], 1 << 30),
        Some('T' | 't') => (&t[..t.len() - 1], 1 << 40),
        _ => (t, 1),
    };
    let n: f64 = num.trim().parse().map_err(|_| format!("'{s}' isn't a size: use K, M, G or T, as in 8G"))?;
    if !(n.is_finite() && n >= 0.0) {
        return Err(format!("'{s}' isn't a size"));
    }
    Ok((n * mult as f64) as u64)
}

/// Bytes in words: `9.1 GB`, `512 MB`.
pub fn size(bytes: u64) -> String {
    const GB: f64 = (1u64 << 30) as f64;
    let b = bytes as f64;
    if b >= GB { format!("{:.1} GB", b / GB) } else { format!("{:.0} MB", b / (1024.0 * 1024.0)) }
}

/// The machine's memory pressure from a `capacity.host` reading's data: macOS's own (`normal`, `warn`, `critical`);
/// on Linux, `critical` when everything stalled on memory 10% of the last 10 s or under 5% is available, `warn` when
/// tasks waited on it 10% of the time or under 12% is available (the capacity plugin's default thresholds).
pub fn memory_pressure(host: &Value) -> Option<&'static str> {
    if let Some(p) = host["macPressure"].as_str() {
        return Some(match p {
            "critical" => "critical",
            "warn" => "warn",
            _ => "normal",
        });
    }
    let total = host["memTotal"].as_u64().filter(|t| *t > 0)?;
    let avail = host["memAvailable"].as_u64().unwrap_or(total) as f64 * 100.0 / total as f64;
    let psi = &host["pressure"]["memory"];
    let (some10, full10) = (psi["some10"].as_f64().unwrap_or(0.0), psi["full10"].as_f64().unwrap_or(0.0));
    Some(if full10 >= 10.0 || avail < 5.0 {
        "critical"
    } else if some10 >= 10.0 || avail < 12.0 {
        "warn"
    } else {
        "normal"
    })
}

fn rank(p: &str) -> u8 {
    match p {
        "critical" => 2,
        "warn" => 1,
        _ => 0,
    }
}

/// Why a node with these limits, `sessions` sessions and its machine's fresh `capacity.host` data (None: no fresh
/// reading, so the memory floor isn't checked) has no room for another session; None when it has room.
pub fn full(limits: &Limits, sessions: usize, host: Option<&Value>) -> Option<String> {
    let mut why = vec![];
    if let Some(max) = limits.max_sessions
        && sessions >= max as usize
    {
        why.push(format!("{sessions} of its {max} sessions are open (capacity.max_sessions)"));
    }
    if let Some(h) = host {
        if let Some(max) = limits.max_swap
            && let Some(used) = h["swapUsed"].as_u64()
            && used > max
        {
            why.push(format!("its machine has {} in swap, over {} (capacity.max_swap)", size(used), size(max)));
        }
        if let Some(max) = limits.max_swap_rate
            && let Some(rate) = h["swapOutRate"].as_u64()
            && rate > max
        {
            why.push(format!(
                "its machine is swapping out {} a second, over {} (capacity.max_swap_rate)",
                size(rate),
                size(max)
            ));
        }
        if let Some(floor) = &limits.memory_pressure
            && let Some(p) = memory_pressure(h)
            && rank(p) >= rank(floor)
            && rank(p) > 0
        {
            why.push(format!("its machine's memory pressure is {p} (capacity.memory_pressure: {floor})"));
        }
    }
    (!why.is_empty()).then(|| why.join("; "))
}

/// A node with room, in a refusal: `server (12 of 40 sessions, swapping out 2 MB a second)`.
pub fn room_words(node: &str, limits: &Limits, sessions: usize, host: Option<&Value>) -> String {
    let mut parts = vec![match limits.max_sessions {
        Some(max) => format!("{sessions} of {max} sessions"),
        None => format!("{sessions} sessions"),
    }];
    if let Some(h) = host {
        // What its limits judge it by: the swap-out rate (and pressure), and swap in use only where max_swap is set.
        if let Some(p) = memory_pressure(h).filter(|p| *p != "normal") {
            parts.push(format!("memory pressure {p}"));
        }
        if let Some(rate) = h["swapOutRate"].as_u64().filter(|r| *r > 0) {
            parts.push(format!("swapping out {} a second", size(rate)));
        }
        if limits.max_swap.is_some()
            && let Some(used) = h["swapUsed"].as_u64()
        {
            parts.push(format!("{} swap", size(used)));
        }
    }
    format!("{node} ({})", parts.join(", "))
}

/// Whether a `capacity.host` reading taken at `at` is fresh enough to judge by at `now`: within three minutes, or
/// twice its `publishEvery` and half a minute when that's longer (as the dashboard marks figures stale).
pub fn fresh(data: &Value, at: jiff::Timestamp, now: jiff::Timestamp) -> bool {
    let every = data["publishEvery"].as_u64().unwrap_or(60);
    let limit = (every * 2 + 30).max(180) as i64;
    let age = now.duration_since(at).as_secs();
    (-60..=limit).contains(&age)
}

/// The refusal a start onto a full `node` gets: why, the nodes with room (None: not known, the control plane being out
/// of reach), and what to do.
pub fn refusal(node: &str, why: &str, with_room: Option<&[String]>) -> String {
    let mut s = format!("{node} has no room for another session: {why}.");
    match with_room {
        None => s.push_str(" Which other nodes have room isn't known now (no link to the control plane)."),
        Some([]) => s.push_str(" No other node you may start on has room either."),
        Some(with_room) => {
            let list = with_room.join(", ");
            let first = with_room[0].split(' ').next().unwrap_or_default();
            s.push_str(&format!(
                " Nodes with room: {list}. Start or resume it on one of them with --on <node> (as in --on {first}; a \
                 handoff takes --to {first})."
            ))
        }
    }
    s.push_str(&format!(
        " Or close a finished session on {node} first (fleetlayer session close <tab>@{node}; it can be resumed later \
         by its session ID)."
    ));
    s
}

#[cfg(test)]
mod tests {
    #[test]
    fn known_names_every_key_and_a_newer_nodes_keys_are_dropped() {
        let all = super::Limits {
            max_sessions: Some(1),
            max_swap: Some(1),
            max_swap_rate: Some(1),
            memory_pressure: Some("warn".into()),
            idle_after: Some(60),
        };
        let v = serde_json::to_value(&all).unwrap();
        let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        let mut known = super::KNOWN.to_vec();
        keys.sort_unstable();
        known.sort_unstable();
        assert_eq!(keys, known);
        #[derive(serde::Deserialize)]
        struct Hello {
            #[serde(default, deserialize_with = "super::from_wire")]
            capacity: Option<super::Limits>,
        }
        let h: Hello =
            serde_json::from_value(serde_json::json!({"capacity": {"maxSessions": 3, "maxGpu": 2}})).unwrap();
        assert_eq!(h.capacity.unwrap().max_sessions, Some(3));
        let h: Hello = serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(h.capacity.is_none());
        // node.yaml's own reading still refuses a key it doesn't know (a typo).
        assert!(serde_json::from_value::<super::Limits>(serde_json::json!({"maxSessionCount": 3})).is_err());
    }

    use super::*;
    use serde_json::json;

    const GB: u64 = 1 << 30;

    #[test]
    fn sizes_parse_with_or_without_b() {
        assert_eq!(parse_size("8G").unwrap(), 8 * GB);
        assert_eq!(parse_size("8GB").unwrap(), 8 * GB);
        assert_eq!(parse_size(" 1.5 gb").unwrap(), 3 * GB / 2);
        assert_eq!(parse_size("512M").unwrap(), 512 << 20);
        assert_eq!(parse_size("100").unwrap(), 100);
        assert!(parse_size("lots").is_err());
        assert!(parse_size("-1G").is_err());
    }

    #[test]
    fn the_cap_counts_sessions() {
        let l = Limits { max_sessions: Some(3), ..Default::default() };
        assert_eq!(full(&l, 2, None), None);
        assert!(full(&l, 3, None).unwrap().contains("3 of its 3 sessions"));
        assert_eq!(full(&Limits::default(), 99, None), None, "no limits: always room");
    }

    #[test]
    fn the_memory_floor_reads_swap_and_pressure() {
        let l = Limits { max_swap: Some(8 * GB), memory_pressure: Some("critical".into()), ..Default::default() };
        let mac = |swap: u64, p: &str| json!({"swapUsed": swap, "macPressure": p, "memTotal": 64 * GB});
        assert_eq!(full(&l, 40, Some(&mac(2 * GB, "warn"))), None);
        assert!(full(&l, 40, Some(&mac(17 * GB, "warn"))).unwrap().contains("17.0 GB in swap, over 8.0 GB"));
        assert!(full(&l, 40, Some(&mac(GB, "critical"))).unwrap().contains("memory pressure is critical"));
        assert_eq!(full(&l, 40, None), None, "no fresh reading: the floor isn't checked");
        // A Mac with swap left from earlier but swapping nothing now has room by its swap-out rate.
        let rate =
            Limits { max_swap_rate: Some(20 << 20), memory_pressure: Some("critical".into()), ..Default::default() };
        let now = |swap: u64, out: u64| json!({"swapUsed": swap, "swapOutRate": out, "macPressure": "normal", "memTotal": 64 * GB});
        assert_eq!(full(&rate, 40, Some(&now(17 * GB, 0))), None, "16 GB in swap, nothing swapping");
        let why = full(&rate, 40, Some(&now(GB, 50 << 20))).unwrap();
        assert!(why.contains("swapping out 50 MB a second, over 20 MB (capacity.max_swap_rate)"), "{why}");
        assert_eq!(
            full(&rate, 40, Some(&json!({"swapUsed": 0, "memTotal": 64 * GB}))),
            None,
            "no rate yet: not judged"
        );
        let linux = json!({"memTotal": 100, "memAvailable": 50, "swapUsed": 90, "swapOutRate": 30 << 20,
            "pressure": {"memory": {"some10": 0.0, "full10": 0.0}}});
        assert!(full(&rate, 1, Some(&linux)).unwrap().contains("capacity.max_swap_rate"));
        assert_eq!(
            room_words("mac", &rate, 3, Some(&now(17 * GB, 0))),
            "mac (3 sessions)",
            "swap left over isn't shown"
        );
        assert_eq!(room_words("mac", &rate, 3, Some(&now(0, 2 << 20))), "mac (3 sessions, swapping out 2 MB a second)");
        let warn = Limits { memory_pressure: Some("warn".into()), ..Default::default() };
        assert!(full(&warn, 1, Some(&mac(0, "warn"))).is_some());
        assert_eq!(full(&warn, 1, Some(&mac(0, "normal"))), None);
    }

    #[test]
    fn linux_pressure_from_psi_and_available_memory() {
        let linux = |avail: u64, some10: f64, full10: f64| json!({"memTotal": 100, "memAvailable": avail, "pressure": {"memory": {"some10": some10, "some60": 0.0, "full10": full10}}});
        assert_eq!(memory_pressure(&linux(50, 0.0, 0.0)), Some("normal"));
        assert_eq!(memory_pressure(&linux(10, 0.0, 0.0)), Some("warn"));
        assert_eq!(memory_pressure(&linux(50, 12.0, 0.0)), Some("warn"));
        assert_eq!(memory_pressure(&linux(4, 0.0, 0.0)), Some("critical"));
        assert_eq!(memory_pressure(&linux(50, 30.0, 15.0)), Some("critical"));
        assert_eq!(memory_pressure(&json!({})), None);
    }

    #[test]
    fn limits_are_checked() {
        assert!(Limits { max_sessions: Some(0), ..Default::default() }.check().is_err());
        assert!(Limits { memory_pressure: Some("high".into()), ..Default::default() }.check().is_err());
        assert!(
            Limits { max_sessions: Some(30), memory_pressure: Some("warn".into()), ..Default::default() }
                .check()
                .is_ok()
        );
    }

    #[test]
    fn a_refusal_names_nodes_with_room_and_what_to_do() {
        let l = Limits { max_sessions: Some(40), ..Default::default() };
        let room = room_words("server", &l, 12, Some(&json!({"swapUsed": 0})));
        assert_eq!(room, "server (12 of 40 sessions)");
        let r = refusal("laptop", "40 of its 40 sessions are open", Some(&[room]));
        assert!(r.starts_with("laptop has no room for another session: 40 of its 40 sessions are open."));
        assert!(r.contains("--on server"), "{r}");
        assert!(r.contains("fleetlayer session close <tab>@laptop"));
        assert!(refusal("laptop", "x", Some(&[])).contains("No other node you may start on has room"));
        assert!(refusal("laptop", "x", None).contains("isn't known now"));
    }

    #[test]
    fn stale_readings_arent_judged_by() {
        let now: jiff::Timestamp = "2026-12-04T10:00:00Z".parse().unwrap();
        let ago = |s: i64| now.checked_sub(jiff::SignedDuration::from_secs(s)).unwrap();
        let d = json!({"publishEvery": 60});
        assert!(fresh(&d, ago(100), now));
        assert!(!fresh(&d, ago(200), now));
        assert!(fresh(&json!({"publishEvery": 300}), ago(500), now));
    }
}
