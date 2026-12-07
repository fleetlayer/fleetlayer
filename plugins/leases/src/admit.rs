//! Admission by headroom: a kind with `admit:` starts a waiting lease only while its machine has room, from the newest
//! `capacity.host` reading (the capacity plugin) and, when the kind names a person, their `presence` reading. A
//! reading that's missing or stale means room is unknown, which starts nothing either. Losing room never ends a held
//! lease: it only stops new starts.
//!
//! ```yaml
//! admit:
//!   machine: laptop          # whose capacity.host reading decides: its key (the hostname) or its node's name
//!   node: laptop             # only trust that reading from this node (optional, recommended)
//!   worst_state: busy        # ok or busy (default busy): strained and critical never admit
//!   memory_free: 8G          # at least this available
//!   on_power: true           # not on battery
//!   presence: { person: alex, node: home-presence, in: [away, asleep] }
//!   fresh: 2m                # older readings count as unknown (default 2m)
//! ```

use jiff::{SignedDuration, Timestamp};
use serde::Deserialize;
use serde_json::Value;

/// The reading kinds admission reads.
pub const CAPACITY_KIND: &str = "capacity.host";
pub const PRESENCE_KIND: &str = "presence";

pub const DEFAULT_FRESH: SignedDuration = SignedDuration::from_mins(2);
/// Presence is published on change and every few minutes: its readings may be older than capacity's.
const PRESENCE_FRESH: SignedDuration = SignedDuration::from_mins(10);
const PRESENCE_STATES: &[&str] = &["present", "semi_present", "away", "asleep"];

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum RawSize {
    Text(String),
    Bytes(u64),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawAdmit {
    machine: String,
    node: Option<String>,
    worst_state: Option<String>,
    memory_free: Option<RawSize>,
    #[serde(default)]
    on_power: bool,
    presence: Option<RawPresence>,
    fresh: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPresence {
    person: String,
    node: String,
    #[serde(rename = "in")]
    states: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Presence {
    pub person: String,
    /// The presence authority's node: a `presence` reading from any other node is ignored, since any node that may
    /// publish readings could claim the person is away.
    pub node: String,
    pub states: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Admit {
    pub machine: String,
    /// Only trust the capacity reading from this node.
    pub node: Option<String>,
    /// `ok` or `busy`.
    pub worst_state: String,
    pub memory_free: Option<u64>,
    pub on_power: bool,
    pub presence: Option<Presence>,
    pub fresh: SignedDuration,
}

/// Why a kind may not start a lease now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoRoom {
    /// The machine is short of room: holders are told to finish up.
    Short(String),
    /// Room can't be told (no reading, a stale one, readings that can't be read): nothing starts, nobody is told.
    Unknown(String),
}

impl NoRoom {
    pub fn words(&self) -> &str {
        match self {
            NoRoom::Short(w) | NoRoom::Unknown(w) => w,
        }
    }
}

/// `8G`, `512M`, `1.5G`, `2T` (powers of 1024); a bare number is bytes.
pub fn parse_size(s: &str) -> Result<u64, String> {
    let s = s.trim();
    let (num, mult) = match s.chars().last() {
        Some('K' | 'k') => (&s[..s.len() - 1], 1u64 << 10),
        Some('M' | 'm') => (&s[..s.len() - 1], 1 << 20),
        Some('G' | 'g') => (&s[..s.len() - 1], 1 << 30),
        Some('T' | 't') => (&s[..s.len() - 1], 1 << 40),
        _ => (s, 1),
    };
    let n: f64 = num.trim().parse().map_err(|_| format!("'{s}' isn't a size: use K, M, G or T, as in 8G"))?;
    if !(n.is_finite() && n >= 0.0) {
        return Err(format!("'{s}' isn't a size"));
    }
    Ok((n * mult as f64) as u64)
}

pub(crate) fn node_name(s: &str, what: &str) -> Result<String, String> {
    let s = s.trim();
    if s.is_empty() || s.len() > 128 || s.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(format!("{what}: a node's name"));
    }
    Ok(s.to_string())
}

pub fn admit(raw: RawAdmit) -> Result<Admit, String> {
    let machine = raw.machine.trim().to_string();
    if machine.is_empty() || machine.len() > 128 || machine.chars().any(char::is_control) {
        return Err("admit.machine: the machine's name, as its capacity reading is keyed".into());
    }
    let node = raw.node.as_deref().map(|n| node_name(n, "admit.node")).transpose()?;
    let worst_state = raw.worst_state.unwrap_or_else(|| "busy".into());
    if !matches!(worst_state.as_str(), "ok" | "busy") {
        return Err(format!("admit.worst_state: ok or busy, not '{worst_state}' (strained and critical never admit)"));
    }
    let memory_free = match raw.memory_free {
        None => None,
        Some(RawSize::Bytes(b)) => Some(b),
        Some(RawSize::Text(t)) => Some(parse_size(&t).map_err(|e| format!("admit.memory_free: {e}"))?),
    };
    let presence = match raw.presence {
        None => None,
        Some(p) => {
            if p.person.trim().is_empty() {
                return Err("admit.presence.person: the person's handle".into());
            }
            let node = node_name(&p.node, "admit.presence.node (the presence authority's node)")?;
            if p.states.is_empty() {
                return Err("admit.presence.in: at least one of present, semi_present, away, asleep".into());
            }
            if let Some(bad) = p.states.iter().find(|s| !PRESENCE_STATES.contains(&s.as_str())) {
                return Err(format!("admit.presence.in: '{bad}' isn't one of present, semi_present, away, asleep"));
            }
            Some(Presence { person: p.person, node, states: p.states })
        }
    };
    let fresh = match raw.fresh {
        Some(f) => crate::settings::parse_duration(&f).map_err(|e| format!("admit.fresh: {e}"))?,
        None => DEFAULT_FRESH,
    };
    Ok(Admit { machine, node, worst_state, memory_free, on_power: raw.on_power, presence, fresh })
}

fn rank(state: &str) -> u8 {
    match state {
        "ok" => 0,
        "busy" => 1,
        "strained" => 2,
        _ => 3,
    }
}

fn gb(b: u64) -> String {
    format!("{:.1} GB", b as f64 / (1u64 << 30) as f64)
}

/// The newest reading of `kind` and `key`, from `node` when one is named. A reading as the node passes it:
/// `{kind, key, node, at, data}`.
fn newest<'a>(readings: &'a [Value], kind: &str, key: &str, node: Option<&str>) -> Option<&'a Value> {
    readings
        .iter()
        .filter(|r| r["kind"].as_str() == Some(kind) && r["key"].as_str() == Some(key))
        .filter(|r| node.is_none_or(|n| r["node"].as_str() == Some(n)))
        .max_by_key(|r| r["at"].as_str().and_then(|a| a.parse::<Timestamp>().ok()))
}

fn too_old(r: &Value, fresh: SignedDuration, now: Timestamp) -> Option<String> {
    match r["at"].as_str().and_then(|a| a.parse::<Timestamp>().ok()) {
        None => Some("its reading has no time".into()),
        Some(at) if now.duration_since(at) > fresh => {
            Some(format!("its newest reading is from {}", crate::engine::short(at)))
        }
        Some(_) => None,
    }
}

/// The capacity reading that decides for `a.machine`: the one keyed by that name, or else, when the machine is a
/// node's name, the one machine that node reports (the capacity plugin keys its reading by hostname, which is often
/// not the node's name). Only machines with a fresh reading count there: a hostname the machine had before (a laptop's
/// follows DHCP) leaves an old reading behind that isn't a second machine. When there's none, the words say which
/// machines do have readings.
fn capacity_reading<'a>(a: &Admit, readings: &'a [Value], now: Timestamp) -> Result<&'a Value, NoRoom> {
    let m = &a.machine;
    if let Some(r) = newest(readings, CAPACITY_KIND, m, a.node.as_deref()) {
        return Ok(r);
    }
    let caps = || readings.iter().filter(|r| r["kind"].as_str() == Some(CAPACITY_KIND));
    if a.node.as_ref().is_none_or(|n| n == m) {
        let mut all: Vec<&str> =
            caps().filter(|r| r["node"].as_str() == Some(m)).filter_map(|r| r["key"].as_str()).collect();
        all.sort_unstable();
        all.dedup();
        let fresh: Vec<&str> = all
            .iter()
            .copied()
            .filter(|k| newest(readings, CAPACITY_KIND, k, Some(m)).is_some_and(|r| too_old(r, a.fresh, now).is_none()))
            .collect();
        // None fresh: the newest of them, which then says it's too old.
        let keys = if fresh.is_empty() {
            let newest_key = all.iter().copied().max_by_key(|k| {
                newest(readings, CAPACITY_KIND, k, Some(m)).and_then(|r| r["at"].as_str().map(str::to_string))
            });
            newest_key.into_iter().collect()
        } else {
            fresh
        };
        match keys[..] {
            [key] => return Ok(newest(readings, CAPACITY_KIND, key, Some(m)).expect("a reading of that key")),
            [] => {}
            _ => {
                return Err(NoRoom::Unknown(format!(
                    "node {m} reports capacity for more than one machine ({}): name one as the kind's machine",
                    keys.join(", ")
                )));
            }
        }
    }
    let mut known: Vec<String> = caps()
        .filter_map(|r| Some(format!("{} (node {})", r["key"].as_str()?, r["node"].as_str().unwrap_or("?"))))
        .collect();
    known.sort_unstable();
    known.dedup();
    let from = a.node.as_ref().map(|n| format!(" from node {n}")).unwrap_or_default();
    Err(NoRoom::Unknown(if known.is_empty() {
        format!(
            "no capacity reading for {m}{from} (is the capacity plugin running there, and may the authority's node \
             read it?)"
        )
    } else {
        format!(
            "no capacity reading for {m}{from}; machines with capacity readings: {} (the kind's machine is one of \
             these, or its node's name)",
            known.join(", ")
        )
    }))
}

/// Whether the kind may start a lease now: Ok, or why not, in words for the person and the agents waiting.
pub fn room(a: &Admit, readings: &[Value], now: Timestamp) -> Result<(), NoRoom> {
    let m = &a.machine;
    let r = capacity_reading(a, readings, now)?;
    if let Some(why) = too_old(r, a.fresh, now) {
        return Err(NoRoom::Unknown(format!("{m}'s capacity is unknown: {why}")));
    }
    let d = &r["data"];
    let state = d["state"].as_str().unwrap_or("unknown");
    if state == "unknown" || !matches!(state, "ok" | "busy" | "strained" | "critical") {
        return Err(NoRoom::Unknown(format!("{m}'s capacity reading has no state")));
    }
    if rank(state) > rank(&a.worst_state) {
        let why: Vec<&str> = d["reasons"].as_array().into_iter().flatten().filter_map(Value::as_str).take(2).collect();
        return Err(NoRoom::Short(if why.is_empty() {
            format!("{m} is {state}")
        } else {
            format!("{m} is {state}: {}", why.join("; "))
        }));
    }
    if let Some(need) = a.memory_free {
        let Some(avail) = d["memAvailable"].as_u64() else {
            return Err(NoRoom::Unknown(format!("{m}'s free memory isn't in its reading")));
        };
        if avail < need {
            return Err(NoRoom::Short(format!(
                "{m} has {} of memory free, under the {} this kind needs",
                gb(avail),
                gb(need)
            )));
        }
    }
    if a.on_power {
        match d["power"]["onBattery"].as_bool() {
            Some(false) => {}
            Some(true) => return Err(NoRoom::Short(format!("{m} is on battery"))),
            None => return Err(NoRoom::Unknown(format!("{m}'s power isn't known"))),
        }
    }
    if let Some(p) = &a.presence {
        let person = &p.person;
        let r = newest(readings, PRESENCE_KIND, person, Some(&p.node)).ok_or_else(|| {
            NoRoom::Unknown(format!(
                "no presence reading for {person} from node {} (may the authority's node read it?)",
                p.node
            ))
        })?;
        if let Some(why) = too_old(r, a.fresh.max(PRESENCE_FRESH), now) {
            return Err(NoRoom::Unknown(format!("{person}'s presence is unknown: {why}")));
        }
        let st = r["data"]["state"].as_str().unwrap_or("unknown");
        if !p.states.iter().any(|s| s == st) {
            return Err(NoRoom::Short(format!(
                "{person} is {} (this kind runs only while {})",
                st.replace('_', " "),
                p.states.join(" or ").replace('_', " ")
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn a() -> Admit {
        admit(
            serde_json::from_value(
                json!({"machine": "laptop", "node": "laptop", "memory_free": "8G", "on_power": true,
            "presence": {"person": "alex", "node": "edge", "in": ["away", "asleep"]}}),
            )
            .unwrap(),
        )
        .unwrap()
    }

    fn cap(at: Timestamp, state: &str, free_gb: u64, battery: bool) -> Value {
        json!({"kind": "capacity.host", "key": "laptop", "node": "laptop", "at": at.to_string(),
            "data": {"state": state, "reasons": ["memory 92% used (2.0 GB free)"], "memAvailable": free_gb << 30,
                     "power": {"onBattery": battery}}})
    }

    fn pres(at: Timestamp, state: &str) -> Value {
        json!({"kind": "presence", "key": "alex", "node": "edge", "at": at.to_string(), "data": {"state": state}})
    }

    fn short(s: &str) -> Result<(), NoRoom> {
        Err(NoRoom::Short(s.into()))
    }

    fn on(r: Value, key: &str, node: &str) -> Value {
        let mut r = r;
        r["key"] = json!(key);
        r["node"] = json!(node);
        r
    }

    #[test]
    fn a_node_s_name_finds_the_one_machine_it_reports() {
        let now = Timestamp::now();
        let mut k = a();
        k.presence = None;
        (k.machine, k.node) = ("nathans-mac".into(), None);
        // The capacity plugin keys by hostname; the node is named otherwise.
        let mac = on(cap(now, "ok", 12, false), "macbook-pro-3", "nathans-mac");
        let other = on(cap(now, "strained", 1, false), "pve", "pve");
        assert_eq!(room(&k, &[other.clone(), mac.clone()], now), Ok(()));
        // The same with the node named too.
        k.node = Some("nathans-mac".into());
        assert_eq!(room(&k, &[other.clone(), mac.clone()], now), Ok(()));
        // A node reporting two machines is ambiguous.
        let two = on(cap(now, "ok", 12, false), "vm-2", "nathans-mac");
        let e = room(&k, &[mac.clone(), two], now).unwrap_err();
        assert!(e.words().contains("more than one machine (macbook-pro-3, vm-2)"), "{e:?}");
        // Not a reading left under a hostname the machine had before (DHCP renamed it): only fresh ones count.
        let renamed = on(cap(now, "ok", 12, false), "mac", "nathans-mac");
        let stale = on(cap(now - SignedDuration::from_hours(3), "ok", 12, false), "macbook-pro-3", "nathans-mac");
        assert_eq!(room(&k, &[stale.clone(), renamed], now), Ok(()), "sc-8605");
        // Only stale ones: room is unknown, saying how old.
        let e = room(&k, std::slice::from_ref(&stale), now).unwrap_err();
        assert!(e.words().contains("newest reading is from"), "{e:?}");
        // A name that's neither a reading's machine nor a node says which machines there are.
        k.machine = "laptop".into();
        k.node = None;
        let e = room(&k, &[other, mac], now).unwrap_err();
        assert_eq!(
            e,
            NoRoom::Unknown(
                "no capacity reading for laptop; machines with capacity readings: macbook-pro-3 (node nathans-mac), \
                 pve (node pve) (the kind's machine is one of these, or its node's name)"
                    .into()
            )
        );
        // A node named apart from the machine never falls back to another node's readings.
        k.machine = "pve".into();
        k.node = Some("nathans-mac".into());
        assert!(matches!(room(&k, &[on(cap(now, "ok", 12, false), "pve", "pve")], now), Err(NoRoom::Unknown(_))));
    }

    #[test]
    fn room_when_every_rule_holds() {
        let now = Timestamp::now();
        assert_eq!(room(&a(), &[cap(now, "busy", 12, false), pres(now, "away")], now), Ok(()));
    }

    #[test]
    fn each_rule_says_why_not() {
        let now = Timestamp::now();
        let r = |c: Value, p: Value| room(&a(), &[c, p], now);
        assert_eq!(
            r(cap(now, "strained", 12, false), pres(now, "away")),
            short("laptop is strained: memory 92% used (2.0 GB free)")
        );
        assert_eq!(
            r(cap(now, "ok", 4, false), pres(now, "away")),
            short("laptop has 4.0 GB of memory free, under the 8.0 GB this kind needs")
        );
        assert_eq!(r(cap(now, "ok", 12, true), pres(now, "away")), short("laptop is on battery"));
        assert_eq!(
            r(cap(now, "ok", 12, false), pres(now, "present")),
            short("alex is present (this kind runs only while away or asleep)")
        );
    }

    #[test]
    fn missing_stale_or_incomplete_readings_are_unknown() {
        let now = Timestamp::now();
        let old = now - SignedDuration::from_mins(5);
        let unknown = |r: Result<(), NoRoom>| matches!(r, Err(NoRoom::Unknown(_)));
        assert!(unknown(room(&a(), &[], now)));
        assert!(unknown(room(&a(), &[cap(old, "ok", 12, false), pres(now, "away")], now)));
        assert!(unknown(room(&a(), &[cap(now, "ok", 12, false)], now)));
        assert!(unknown(room(
            &a(),
            &[cap(now, "ok", 12, false), pres(now - SignedDuration::from_mins(11), "away")],
            now
        )));
        let mut no_power = cap(now, "ok", 12, false);
        no_power["data"]["power"] = json!({});
        assert!(unknown(room(&a(), &[no_power, pres(now, "away")], now)));
        // The newest of several readings decides.
        let readings = [cap(old, "critical", 1, true), cap(now, "ok", 12, false), pres(now, "asleep")];
        assert_eq!(room(&a(), &readings, now), Ok(()));
    }

    #[test]
    fn readings_from_other_nodes_are_ignored() {
        let now = Timestamp::now();
        let mut fake_presence = pres(now, "away");
        fake_presence["node"] = json!("agents");
        let mut fake_cap = cap(now, "ok", 12, false);
        fake_cap["node"] = json!("agents");
        assert!(matches!(room(&a(), &[cap(now, "ok", 12, false), fake_presence], now), Err(NoRoom::Unknown(_))));
        assert!(matches!(room(&a(), &[fake_cap, pres(now, "away")], now), Err(NoRoom::Unknown(_))));
    }

    #[test]
    fn settings_are_checked() {
        let bad = |v: Value| admit(serde_json::from_value(v).unwrap()).unwrap_err();
        assert!(bad(json!({"machine": "x", "worst_state": "strained"})).contains("never admit"));
        assert!(bad(json!({"machine": "x", "memory_free": "lots"})).contains("isn't a size"));
        assert!(
            bad(json!({"machine": "x", "presence": {"person": "a", "node": "n", "in": ["idle"]}})).contains("'idle'")
        );
        assert!(
            serde_json::from_value::<RawAdmit>(json!({"machine": "x", "presence": {"person": "a", "in": ["away"]}}))
                .is_err()
        );
        assert_eq!(parse_size("1.5G"), Ok(3 << 29));
        let n = admit(serde_json::from_value(json!({"machine": "x", "memory_free": 8589934592u64})).unwrap()).unwrap();
        assert_eq!(n.memory_free, Some(8 << 30));
        let d = admit(serde_json::from_value(json!({"machine": "x"})).unwrap()).unwrap();
        assert_eq!((d.worst_state.as_str(), d.fresh), ("busy", DEFAULT_FRESH));
    }
}
