//! Threshold watches (`watches:` in the plugin's config, `docs/plugins/capacity.md`): a figure of the machine's that
//! has been above or below a threshold for long enough trips its watch, and one that has been back for `clear_after`
//! clears it. Each trip and each clear is one `capacity.watch` event, never repeated: a session that owns the machine
//! hears "the build box has been idle for an hour" once, and "it's busy again" once.
//!
//! A watch can wait on a lease kind (`unless_lease`): it can't trip while a lease of that kind is held, waited for or
//! asked for, by the leases authority's `lease.kind` reading. That reading is trusted only from the node named, and
//! one that's missing or stale counts as in use: a box wrongly called idle gets paused, the costly mistake.
//!
//! What has tripped (and the events not yet taken) is kept in `watches.json` in the state directory, so a restart
//! neither trips a watch again nor loses an event. How long a figure has been past its threshold isn't: after a
//! restart that time starts again (the safe side for an idle watch).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use fleetlayer_protocol::ext::Event;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::model::Host;

/// The channel watches publish on unless they name another.
pub const CHANNEL: &str = "capacity";
/// The event a trip or a clear is.
pub const EVENT: &str = "capacity.watch";
/// The reading `unless_lease` reads.
pub const LEASE_KIND: &str = "lease.kind";
const CLEAR_AFTER: Duration = Duration::from_secs(120);
const LEASE_FRESH: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawWatch {
    name: String,
    metric: String,
    above: Option<Value>,
    below: Option<Value>,
    #[serde(rename = "for")]
    for_: String,
    clear_after: Option<String>,
    mount: Option<String>,
    unless_lease: Option<RawUnlessLease>,
    channel: Option<String>,
    note: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawUnlessLease {
    kind: String,
    node: String,
    fresh: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Metric {
    Cpu,
    Load,
    MemoryAvailable,
    SwapUsed,
    SwapUsedGb,
    SwapOutMbS,
    CpuPressure,
    MemoryPressure,
    IoPressure,
    DiskFree,
    State,
}

const METRICS: [(&str, Metric); 11] = [
    ("cpu", Metric::Cpu),
    ("load", Metric::Load),
    ("memory_available", Metric::MemoryAvailable),
    ("swap_used", Metric::SwapUsed),
    ("swap_used_gb", Metric::SwapUsedGb),
    ("swap_out_mb_s", Metric::SwapOutMbS),
    ("cpu_pressure", Metric::CpuPressure),
    ("memory_pressure", Metric::MemoryPressure),
    ("io_pressure", Metric::IoPressure),
    ("disk_free", Metric::DiskFree),
    ("state", Metric::State),
];

const STATES: [&str; 4] = ["ok", "busy", "strained", "critical"];

#[derive(Debug, Clone, PartialEq)]
pub struct UnlessLease {
    pub kind: String,
    pub node: String,
    pub fresh: Duration,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Watch {
    pub name: String,
    pub metric: Metric,
    pub metric_name: String,
    /// True: trips above the threshold; false: below.
    pub above: bool,
    pub threshold: f64,
    pub for_: Duration,
    pub clear_after: Duration,
    /// For `disk_free`: the file system mounted here; None: the fullest.
    pub mount: Option<String>,
    pub unless_lease: Option<UnlessLease>,
    pub channel: String,
    /// Said after a trip's summary: what to do about it (`close finished sessions: <guide>`).
    pub note: Option<String>,
}

fn duration(s: &str, what: &str) -> Result<Duration, String> {
    fleetlayer_protocol::mcp::duration_secs(s, what).map(Duration::from_secs)
}

/// The watches in the config, checked: a mistake names the watch and what's wrong.
pub fn parse(raw: Vec<RawWatch>) -> Result<Vec<Watch>, String> {
    let mut out: Vec<Watch> = vec![];
    for w in raw {
        let name = w.name.trim().to_string();
        let at = |e: String| format!("watch '{name}': {e}");
        if name.is_empty()
            || name.len() > 64
            || !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            return Err(format!(
                "watch '{name}': a name of letters, digits, '-', '_' and '.' (it's in the event's subject)"
            ));
        }
        if out.iter().any(|o| o.name == name) {
            return Err(at("two watches have this name".into()));
        }
        let metric = METRICS.iter().find(|(n, _)| *n == w.metric).map(|(_, m)| *m).ok_or_else(|| {
            at(format!(
                "no metric '{}' (one of {})",
                w.metric,
                METRICS.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ")
            ))
        })?;
        let (above, value) = match (&w.above, &w.below) {
            (Some(v), None) => (true, v),
            (None, Some(v)) => (false, v),
            _ => return Err(at("one of above: or below:".into())),
        };
        let threshold = match (metric, value) {
            (Metric::State, Value::String(s)) => STATES
                .iter()
                .position(|w| w == s)
                .ok_or_else(|| at(format!("'{s}' isn't a state ({})", STATES.join(", "))))?
                as f64,
            (Metric::State, _) => return Err(at(format!("a state to compare with ({})", STATES.join(", ")))),
            (_, Value::Number(n)) => {
                n.as_f64().filter(|f| f.is_finite() && *f >= 0.0).ok_or_else(|| at("a number of 0 or more".into()))?
            }
            _ => {
                return Err(at(
                    "a number (percent; load per CPU for load; GB for swap_used_gb; MB a second for swap_out_mb_s)"
                        .into(),
                ));
            }
        };
        if w.mount.is_some() && metric != Metric::DiskFree {
            return Err(at("mount: is for disk_free".into()));
        }
        let for_ = duration(&w.for_, "for").map_err(at)?;
        let clear_after = match &w.clear_after {
            Some(c) => duration(c, "clear_after").map_err(at)?,
            None => CLEAR_AFTER,
        };
        let unless_lease = match w.unless_lease {
            None => None,
            Some(u) => {
                if u.kind.trim().is_empty() || u.node.trim().is_empty() {
                    return Err(at("unless_lease needs the kind and the leases authority's node".into()));
                }
                let fresh = match &u.fresh {
                    Some(f) => duration(f, "unless_lease.fresh").map_err(at)?,
                    None => LEASE_FRESH,
                };
                Some(UnlessLease { kind: u.kind, node: u.node, fresh })
            }
        };
        let channel = w.channel.unwrap_or_else(|| CHANNEL.into());
        if channel.is_empty()
            || channel.len() > 64
            || !channel.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        {
            return Err(at(format!("'{channel}' isn't a channel name")));
        }
        let note = w.note.map(|n| n.trim().to_string()).filter(|n| !n.is_empty());
        if let Some(n) = &note
            && (n.len() > 500 || n.chars().any(char::is_control))
        {
            return Err(at("note: one line, at most 500 characters".into()));
        }
        out.push(Watch {
            name,
            metric,
            metric_name: w.metric,
            above,
            threshold,
            for_,
            clear_after,
            mount: w.mount,
            unless_lease,
            channel,
            note,
        });
    }
    Ok(out)
}

impl Watch {
    /// The watch's figure in this look, or None when the machine doesn't report it (PSI on a Mac, a mount that's gone).
    pub fn value(&self, h: &Host) -> Option<f64> {
        let pct = |part: u64, total: u64| (total > 0).then(|| part as f64 * 100.0 / total as f64);
        match self.metric {
            Metric::Cpu => h.cpu_pct,
            Metric::Load => {
                let cpus = h.cpu_quota.unwrap_or(h.cpus as f64);
                h.load1.filter(|_| cpus > 0.0).map(|l| l / cpus)
            }
            Metric::MemoryAvailable => pct(h.mem_available, h.mem_total),
            Metric::SwapUsed => Some(pct(h.swap_used, h.swap_total).unwrap_or(0.0)),
            Metric::SwapUsedGb => Some(h.swap_used as f64 / (1u64 << 30) as f64),
            Metric::SwapOutMbS => h.swap_out_rate.map(|r| r as f64 / (1u64 << 20) as f64),
            Metric::CpuPressure => h.pressure.cpu.map(|p| p.some60),
            Metric::MemoryPressure => h.pressure.memory.map(|p| p.some60),
            Metric::IoPressure => h.pressure.io.map(|p| p.some60),
            Metric::DiskFree => match &self.mount {
                Some(m) => h.disks.iter().find(|d| &d.mount == m).map(|d| d.free_pct()),
                None => h.disks.iter().map(|d| d.free_pct()).min_by(f64::total_cmp),
            },
            Metric::State => STATES.iter().position(|s| *s == h.state).map(|p| p as f64),
        }
    }

    fn past(&self, v: f64) -> bool {
        if self.above { v > self.threshold } else { v < self.threshold }
    }

    fn words(&self, v: f64) -> String {
        let side = if self.above { "above" } else { "below" };
        match self.metric {
            Metric::State => format!(
                "state {} ({side} {})",
                STATES.get(v as usize).unwrap_or(&"?"),
                STATES.get(self.threshold as usize).unwrap_or(&"?")
            ),
            Metric::Load => format!("load {v:.2} per CPU ({side} {})", self.threshold),
            Metric::SwapUsedGb => format!("swap {v:.1} GB used ({side} {} GB)", self.threshold),
            Metric::SwapOutMbS => format!("swapping out {v:.1} MB a second ({side} {} MB)", self.threshold),
            _ => format!("{} {v:.1}% ({side} {}%)", self.metric_name, self.threshold),
        }
    }
}

/// Whether a lease of the kind is held, waited for or asked for, from the authority's newest `lease.kind` reading.
/// Missing, stale or from another node: in use.
pub fn lease_in_use(readings: &[Value], u: &UnlessLease, now: Timestamp) -> bool {
    let newest = readings
        .iter()
        .filter(|r| {
            r["kind"] == LEASE_KIND && r["key"].as_str() == Some(&u.kind) && r["node"].as_str() == Some(&u.node)
        })
        .filter_map(|r| Some((r["at"].as_str()?.parse::<Timestamp>().ok()?, r)))
        .max_by_key(|(at, _)| *at);
    let Some((at, r)) = newest else { return true };
    if now.duration_since(at).as_secs() as u64 > u.fresh.as_secs() {
        return true;
    }
    let n = |f: &str| r["data"][f].as_u64().unwrap_or(1);
    n("held") + n("waiting") + n("asking") > 0
}

/// One watch's state.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchState {
    pub tripped: bool,
    /// Since when it has been past its threshold (tripped), or back from it (cleared).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<Timestamp>,
    /// Counts trips, for the events' dedupe keys.
    pub seq: u64,
    /// The figure at the last look.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
    /// Since when the condition has held (not tripped yet), or not held (tripped): not kept across restarts.
    #[serde(skip)]
    pub run_since: Option<Timestamp>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    watches: BTreeMap<String, WatchState>,
    /// Events the node hasn't taken yet, oldest first.
    #[serde(default)]
    pending: Vec<Event>,
}

/// The watches of one machine, with their state.
pub struct Watches {
    pub watches: Vec<Watch>,
    machine: String,
    node: String,
    file: Option<PathBuf>,
    saved: Saved,
}

impl Watches {
    pub fn open(watches: Vec<Watch>, machine: String, node: String, state_dir: Option<&Path>) -> Self {
        let file = state_dir.map(|d| d.join("watches.json"));
        let mut saved: Saved = file
            .as_ref()
            .and_then(|f| std::fs::read(f).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        // A watch removed from the config is forgotten; a pending event of one still goes out.
        saved.watches.retain(|n, _| watches.iter().any(|w| &w.name == n));
        Watches { watches, machine, node, file, saved }
    }

    /// Whether any watch needs the leases authority's readings.
    pub fn need_leases(&self) -> bool {
        self.watches.iter().any(|w| w.unless_lease.is_some())
    }

    /// One look: each watch's figure against its threshold. Trips and clears become pending events (and are saved).
    pub fn look(&mut self, h: &Host, leases: &[Value], now: Timestamp) {
        let mut changed = false;
        for w in &self.watches {
            let st = self.saved.watches.entry(w.name.clone()).or_default();
            let value = w.value(h);
            st.value = value;
            // A figure the machine doesn't report this time changes nothing.
            let Some(v) = value else { continue };
            let in_use = w.unless_lease.as_ref().is_some_and(|u| lease_in_use(leases, u, now));
            let past = w.past(v) && !in_use;
            let elapsed = |since: Option<Timestamp>| since.map_or(0, |s| now.duration_since(s).as_secs().max(0) as u64);
            if !st.tripped {
                if !past {
                    st.run_since = None;
                    continue;
                }
                let since = *st.run_since.get_or_insert(now);
                if elapsed(Some(since)) < w.for_.as_secs() {
                    continue;
                }
                st.tripped = true;
                st.since = Some(since);
                st.seq += 1;
                st.run_since = None;
            } else {
                if past {
                    st.run_since = None;
                    continue;
                }
                let since = *st.run_since.get_or_insert(now);
                if elapsed(Some(since)) < w.clear_after.as_secs() {
                    continue;
                }
                st.tripped = false;
                st.since = Some(since);
                st.run_since = None;
            }
            let state = if st.tripped { "tripped" } else { "cleared" };
            let summary = if st.tripped {
                let mut s = format!("{}: {} for {} min", self.machine, w.words(v), elapsed(st.since) / 60);
                if let Some(n) = &w.note {
                    s.push_str(&format!(". {n}"));
                }
                s
            } else if in_use {
                format!(
                    "{}: {} cleared: a {} lease is in use",
                    self.machine,
                    w.name,
                    w.unless_lease.as_ref().map_or("", |u| u.kind.as_str())
                )
            } else {
                format!("{}: {} cleared: {}", self.machine, w.name, w.words(v))
            };
            self.saved.pending.push(Event {
                channel: w.channel.clone(),
                kind: EVENT.into(),
                subject: Some(format!("{}/{}", self.machine, w.name)),
                at: now,
                dedupe_key: Some(format!("capacity:{}:{}:{}:{state}", self.machine, w.name, st.seq)),
                summary,
                body: json!({
                    "watch": w.name,
                    "machine": self.machine,
                    "node": self.node,
                    "metric": w.metric_name,
                    "op": if w.above { "above" } else { "below" },
                    "threshold": match w.metric {
                        Metric::State => json!(STATES.get(w.threshold as usize)),
                        _ => json!(w.threshold),
                    },
                    "state": state,
                    "value": v,
                    "since": st.since,
                    "unlessLease": w.unless_lease.as_ref().map(|u| &u.kind),
                    "note": w.note,
                }),
            });
            changed = true;
        }
        if changed {
            self.save();
        }
    }

    /// The events to send, oldest first.
    pub fn pending(&self) -> Vec<Event> {
        self.saved.pending.clone()
    }

    /// The node took this one.
    pub fn sent(&mut self, dedupe_key: Option<&str>) {
        let before = self.saved.pending.len();
        self.saved.pending.retain(|e| e.dedupe_key.as_deref() != dedupe_key);
        if self.saved.pending.len() != before {
            self.save();
        }
    }

    /// For the reading: each watch's state.
    pub fn summary(&self) -> Vec<Value> {
        self.watches
            .iter()
            .map(|w| {
                let st = self.saved.watches.get(&w.name).cloned().unwrap_or_default();
                json!({"name": w.name, "state": if st.tripped { "tripped" } else { "clear" }, "since": st.since,
                       "value": st.value})
            })
            .collect()
    }

    fn save(&self) {
        let Some(file) = &self.file else { return };
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = file.with_extension("json.tmp");
        let body = serde_json::to_vec_pretty(&self.saved).unwrap_or_default();
        if std::fs::write(&tmp, body).and_then(|_| std::fs::rename(&tmp, file)).is_err() {
            tracing::warn!("couldn't save the watches' state in {}", file.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Disk, Pressure, PressureSet};

    fn host(cpu: f64) -> Host {
        Host {
            os: "linux".into(),
            cpus: 4,
            cpu_pct: Some(cpu),
            load1: Some(2.0),
            mem_total: 100,
            mem_available: 40,
            swap_total: 0,
            pressure: PressureSet {
                memory: Some(Pressure { some10: 1.0, some60: 3.0, full10: None, full60: None }),
                ..Default::default()
            },
            disks: vec![
                Disk { mount: "/".into(), device: "a".into(), total: 100, avail: 30 },
                Disk { mount: "/data".into(), device: "b".into(), total: 100, avail: 5 },
            ],
            state: "busy".into(),
            ..Default::default()
        }
    }

    fn watches(yaml: Value) -> Vec<Watch> {
        parse(serde_json::from_value(yaml).unwrap()).unwrap()
    }

    fn t(mins: i64) -> Timestamp {
        "2026-12-02T00:00:00Z".parse::<Timestamp>().unwrap() + jiff::SignedDuration::from_mins(mins)
    }

    #[test]
    fn each_metric_reads_its_figure() {
        let h = host(37.5);
        let v = |m: &str, extra: Value| {
            let mut w = json!({"name": "w", "metric": m, "below": 1, "for": "1m"});
            if let (Some(o), Some(e)) = (w.as_object_mut(), extra.as_object()) {
                o.extend(e.clone());
            }
            watches(json!([w]))[0].value(&h)
        };
        assert_eq!(v("cpu", json!({})), Some(37.5));
        assert_eq!(v("load", json!({})), Some(0.5), "per CPU");
        assert_eq!(v("memory_available", json!({})), Some(40.0));
        assert_eq!(v("swap_used", json!({})), Some(0.0), "no swap is none used");
        assert_eq!(v("memory_pressure", json!({})), Some(3.0), "the 60 s figure");
        assert_eq!(v("cpu_pressure", json!({})), None, "not reported: no change");
        assert_eq!(v("disk_free", json!({})), Some(5.0), "the fullest");
        assert_eq!(v("disk_free", json!({"mount": "/"})), Some(30.0));
        assert_eq!(v("disk_free", json!({"mount": "/gone"})), None);
        let state = watches(json!([{"name": "s", "metric": "state", "above": "busy", "for": "1m"}]));
        assert_eq!((state[0].value(&h), state[0].threshold), (Some(1.0), 1.0));
    }

    #[test]
    fn mistakes_name_the_watch() {
        let bad = |w: Value| parse(serde_json::from_value(json!([w])).unwrap()).unwrap_err();
        assert!(bad(json!({"name": "a", "metric": "cpus", "below": 5, "for": "1h"})).contains("no metric 'cpus'"));
        assert!(bad(json!({"name": "a", "metric": "cpu", "for": "1h"})).contains("above: or below:"));
        assert!(bad(json!({"name": "a", "metric": "cpu", "below": 5, "above": 9, "for": "1h"})).contains("one of"));
        assert!(bad(json!({"name": "a", "metric": "cpu", "below": 5, "for": "soon"})).contains("for is like"));
        assert!(bad(json!({"name": "a", "metric": "state", "above": "bad", "for": "1h"})).contains("isn't a state"));
        assert!(bad(json!({"name": "a b", "metric": "cpu", "below": 5, "for": "1h"})).contains("a name of"));
        assert!(
            bad(json!({"name": "a", "metric": "cpu", "below": 5, "for": "1h", "mount": "/"})).contains("disk_free")
        );
        assert!(
            bad(json!({"name": "a", "metric": "cpu", "below": 5, "for": "1h", "unless_lease": {"kind": "b", "node": ""}}))
                .contains("authority's node")
        );
        let two = parse(
            serde_json::from_value(json!([
                {"name": "a", "metric": "cpu", "below": 5, "for": "1h"},
                {"name": "a", "metric": "cpu", "above": 90, "for": "1h"}
            ]))
            .unwrap(),
        );
        assert!(two.unwrap_err().contains("two watches"));
    }

    /// Idle for an hour trips once, however long it stays idle; busy for two minutes clears once; a restart in
    /// between neither trips again nor loses the event the node hadn't taken.
    #[test]
    fn a_watch_trips_once_clears_once_and_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let ws = watches(json!([{"name": "idle", "metric": "cpu", "below": 5, "for": "1h"}]));
        let mut w = Watches::open(ws.clone(), "build-1".into(), "build-1".into(), Some(dir.path()));
        for m in 0..60 {
            w.look(&host(2.0), &[], t(m));
        }
        assert!(w.pending().is_empty(), "59 minutes isn't an hour");
        w.look(&host(9.0), &[], t(60));
        w.look(&host(2.0), &[], t(61));
        w.look(&host(2.0), &[], t(120));
        assert!(w.pending().is_empty(), "a busy look starts the hour again");
        w.look(&host(2.0), &[], t(121));
        let e = w.pending();
        assert_eq!(e.len(), 1);
        assert_eq!((e[0].kind.as_str(), e[0].channel.as_str()), (EVENT, CHANNEL));
        assert_eq!(e[0].subject.as_deref(), Some("build-1/idle"));
        assert_eq!(e[0].body["state"], "tripped");
        assert_eq!(e[0].body["since"], json!(t(61)));
        assert_eq!(e[0].dedupe_key.as_deref(), Some("capacity:build-1:idle:1:tripped"));
        for m in 122..300 {
            w.look(&host(1.0), &[], t(m));
        }
        assert_eq!(w.pending().len(), 1, "once while it stays idle");

        // A restart: still tripped, the untaken event still there.
        let mut w = Watches::open(ws, "build-1".into(), "build-1".into(), Some(dir.path()));
        assert_eq!(w.pending().len(), 1);
        w.sent(Some("capacity:build-1:idle:1:tripped"));
        assert!(w.pending().is_empty());
        w.look(&host(1.0), &[], t(301));
        assert!(w.pending().is_empty(), "not tripped again");
        w.look(&host(50.0), &[], t(302));
        w.look(&host(50.0), &[], t(303));
        assert!(w.pending().is_empty(), "back for one minute isn't clear_after's two");
        w.look(&host(50.0), &[], t(304));
        let e = w.pending();
        assert_eq!((e.len(), e[0].body["state"].as_str()), (1, Some("cleared")));
        assert_eq!(w.summary()[0]["state"], "clear");
    }

    /// A swap alert: swap in GB (a Mac's swap total follows what's in use, so a percentage says nothing there), to the
    /// alerts channel, with what to do in the summary.
    #[test]
    fn a_swap_watch_reads_gb_and_says_what_to_do() {
        let note = "Close finished sessions (they resume by ID) or hand work to a node with room";
        let ws = watches(json!([{"name": "swap", "metric": "swap_used_gb", "above": 8, "for": "10m",
                                 "channel": "alerts", "note": note}]));
        let mut h = host(10.0);
        h.swap_total = 18 << 30;
        h.swap_used = 17 << 30;
        assert_eq!(ws[0].value(&h), Some(17.0));
        let mut w = Watches::open(ws, "mac".into(), "mac".into(), None);
        for m in 0..=10 {
            w.look(&h, &[], t(m));
        }
        let e = w.pending();
        assert_eq!((e.len(), e[0].channel.as_str()), (1, "alerts"));
        assert_eq!(e[0].summary, format!("mac: swap 17.0 GB used (above 8 GB) for 10 min. {note}"));
        assert_eq!(e[0].body["note"], note);
        // The swap-out rate: what hurts now, where swap used stays high long after on a Mac.
        let rate = watches(json!([{"name": "swapping", "metric": "swap_out_mb_s", "above": 20, "for": "10m"}]));
        assert_eq!(rate[0].value(&h), None, "no rate yet: nothing changes");
        h.swap_out_rate = Some(30 << 20);
        assert_eq!(rate[0].value(&h), Some(30.0));
        let mut w = Watches::open(rate, "mac".into(), "mac".into(), None);
        for m in 0..=10 {
            w.look(&h, &[], t(m));
        }
        assert_eq!(w.pending()[0].summary, "mac: swapping out 30.0 MB a second (above 20 MB) for 10 min");
        let bad = |n: &str| {
            parse(
                serde_json::from_value(json!([{"name": "a", "metric": "cpu", "above": 5, "for": "1h", "note": n}]))
                    .unwrap(),
            )
        };
        assert!(bad("two\nlines").unwrap_err().contains("note"));
        assert!(bad("  ").unwrap()[0].note.is_none());
    }

    fn lease(at: Timestamp, node: &str, held: u64, waiting: u64) -> Value {
        json!({"kind": LEASE_KIND, "key": "build-1", "node": node, "at": at.to_string(),
               "data": {"held": held, "waiting": waiting, "asking": 0}})
    }

    /// With unless_lease, a watch trips only on a fresh reading from the named node that shows nobody holding,
    /// waiting for or asking for a lease of the kind. Anything else counts as in use.
    #[test]
    fn unless_lease_trips_only_on_a_fresh_trusted_reading_of_an_unused_kind() {
        let ws = watches(json!([{"name": "idle", "metric": "cpu", "below": 5, "for": "1h",
                                  "unless_lease": {"kind": "build-1", "node": "agents"}}]));
        let u = ws[0].unless_lease.clone().unwrap();
        assert!(!lease_in_use(&[lease(t(0), "agents", 0, 0)], &u, t(1)));
        assert!(lease_in_use(&[lease(t(0), "agents", 1, 0)], &u, t(1)), "held");
        assert!(lease_in_use(&[lease(t(0), "agents", 0, 2)], &u, t(1)), "waited for");
        assert!(lease_in_use(&[lease(t(0), "agents", 0, 0)], &u, t(3)), "stale");
        assert!(lease_in_use(&[lease(t(0), "elsewhere", 0, 0)], &u, t(1)), "from a node that isn't the authority");
        assert!(lease_in_use(&[], &u, t(1)), "no reading");
        assert!(
            !lease_in_use(&[lease(t(0), "agents", 1, 0), lease(t(1), "agents", 0, 0)], &u, t(2)),
            "the newest counts"
        );

        let mut w = Watches::open(ws, "build-1".into(), "build-1".into(), None);
        for m in 0..=61 {
            w.look(&host(1.0), &[lease(t(m), "agents", 0, 0)], t(m));
        }
        assert_eq!(w.pending().len(), 1, "idle and unused for an hour");
        // A lease starts: it clears after clear_after, though the CPU is still idle.
        for m in 62..=64 {
            w.look(&host(1.0), &[lease(t(m), "agents", 1, 0)], t(m));
        }
        let e = w.pending();
        assert_eq!(e.len(), 2);
        assert_eq!(e[1].body["state"], "cleared");
        assert!(e[1].summary.contains("lease is in use"), "{}", e[1].summary);
    }
}
