//! One state per machine and per boundary, `ok`, `busy`, `strained` or `critical`, with each reason in words, from
//! rules a person can read (`docs/plugins/capacity.md`). The thresholds are settings with these defaults.

use serde::Deserialize;

use crate::model::{Boundary, Host};

const GB: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Thresholds {
    /// Memory available below this share of the total: critical.
    pub memory_available_critical: f64,
    /// ...and below this: strained.
    pub memory_available_strained: f64,
    /// Memory pressure, `full avg10`, at or above this: critical.
    pub memory_full_critical: f64,
    /// Memory pressure, `some avg10`, at or above this: strained.
    pub memory_some_strained: f64,
    /// Swap used above this share of the swap total while memory pressure is up: critical. Linux only: macOS sizes its
    /// swap to what's in use, so there the share is always near 100%.
    pub swap_critical: f64,
    /// macOS: swap used above this share of physical memory, while it's swapping out (or the rate isn't known): busy.
    pub mac_swap_ram_busy: f64,
    /// ...and above this share: strained.
    pub mac_swap_ram_strained: f64,
    /// macOS: swapping out at least this many bytes a second over the last minute makes its swap count. Below it,
    /// swap in use is what's left from earlier: macOS frees it only as its pages are touched again.
    pub mac_swap_out_rate: u64,
    /// CPU pressure, `some avg10`, at or above this: strained.
    pub cpu_some_strained: f64,
    /// ...and at or above this: busy.
    pub cpu_some_busy: f64,
    /// CPU busy above this share: busy.
    pub cpu_busy: f64,
    /// IO pressure, `some avg10`, at or above this: busy.
    pub io_some_busy: f64,
    /// A disk with less free than this share: critical (or under 2 GB and under 10%).
    pub disk_free_critical: f64,
    /// ...and less than this: strained (or under 10 GB and under 15%).
    pub disk_free_strained: f64,
}

impl Default for Thresholds {
    fn default() -> Self {
        Thresholds {
            memory_available_critical: 5.0,
            memory_available_strained: 12.0,
            memory_full_critical: 10.0,
            memory_some_strained: 10.0,
            swap_critical: 80.0,
            mac_swap_ram_busy: 50.0,
            mac_swap_ram_strained: 100.0,
            mac_swap_out_rate: 1024 * 1024,
            cpu_some_strained: 60.0,
            cpu_some_busy: 25.0,
            cpu_busy: 80.0,
            io_some_busy: 30.0,
            disk_free_critical: 3.0,
            disk_free_strained: 8.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Ok,
    Busy,
    Strained,
    Critical,
}

impl Level {
    pub fn word(self) -> &'static str {
        match self {
            Level::Ok => "ok",
            Level::Busy => "busy",
            Level::Strained => "strained",
            Level::Critical => "critical",
        }
    }
}

struct Verdict {
    level: Level,
    reasons: Vec<(Level, String)>,
}

impl Verdict {
    fn new() -> Self {
        Verdict { level: Level::Ok, reasons: vec![] }
    }
    fn add(&mut self, level: Level, why: String) {
        self.level = self.level.max(level);
        self.reasons.push((level, why));
    }
    /// The worst reasons first.
    fn finish(mut self) -> (String, Vec<String>) {
        self.reasons.sort_by_key(|r| std::cmp::Reverse(r.0));
        (self.level.word().into(), self.reasons.into_iter().map(|(_, w)| w).collect())
    }
}

pub fn size(bytes: u64) -> String {
    let b = bytes as f64;
    if bytes >= GB { format!("{:.1} GB", b / GB as f64) } else { format!("{:.0} MB", b / (1024.0 * 1024.0)) }
}

fn days_words(d: f64) -> String {
    if d < 1.0 { format!("{:.0} hours", (d * 24.0).max(1.0)) } else { format!("{d:.1} days") }
}

/// Decide the machine's state, and each boundary's.
pub fn judge(h: &mut Host, t: &Thresholds) {
    let mut v = Verdict::new();
    let mem_pressure = h.pressure.memory;
    // Memory.
    if h.mem_total > 0 {
        let avail = h.mem_available as f64 * 100.0 / h.mem_total as f64;
        let words = format!("memory {:.0}% used ({} free)", 100.0 - avail, size(h.mem_available));
        if avail < t.memory_available_critical {
            v.add(Level::Critical, words);
        } else if avail < t.memory_available_strained {
            v.add(Level::Strained, words);
        }
    }
    if let Some(p) = mem_pressure {
        if let Some(full) = p.full10.filter(|f| *f >= t.memory_full_critical) {
            v.add(Level::Critical, format!("everything stalled on memory {full:.0}% of the last 10 s"));
        } else if p.some10 >= t.memory_some_strained {
            v.add(Level::Strained, format!("tasks waited on memory {:.0}% of the last 10 s", p.some10));
        }
    }
    if h.os == "macos" {
        // macOS creates and deletes swap files as it needs them, so swap used against the swap total stays near 100%
        // whenever any swap is in use. Judge it against physical memory instead, and let the kernel's own pressure
        // level (what Activity Monitor graphs) say when memory is really short.
        let swapping = h.swap_out_rate.is_none_or(|r| r >= t.mac_swap_out_rate);
        if h.mem_total > 0 && swapping {
            let of_ram = h.swap_used as f64 * 100.0 / h.mem_total as f64;
            let words = format!("swap is {:.1}× RAM", of_ram / 100.0);
            if of_ram > t.mac_swap_ram_strained {
                v.add(Level::Strained, words);
            } else if of_ram > t.mac_swap_ram_busy {
                v.add(Level::Busy, words);
            }
        }
        // `warn` is ordinary on a Mac in daily use (its owner, 30 Nov 2026: "i use my laptop like this all the time,
        // nothing breaks"), so it only makes the machine busy; `critical` is the real shortage.
        match h.mac_pressure.as_deref() {
            Some("critical") => v.add(Level::Critical, "macOS memory pressure is critical".into()),
            Some("warn") => v.add(Level::Busy, "macOS memory pressure is elevated".into()),
            _ => {}
        }
    } else if h.swap_total > 0 && mem_pressure.is_some_and(|p| p.some10 >= 1.0) {
        let used = h.swap_used as f64 * 100.0 / h.swap_total as f64;
        if used > t.swap_critical {
            v.add(Level::Critical, format!("swap {used:.0}% used and memory under pressure"));
        }
    }
    // CPU and IO.
    if let Some(p) = h.pressure.cpu {
        if p.some10 >= t.cpu_some_strained {
            v.add(Level::Strained, format!("tasks waited for a CPU {:.0}% of the last 10 s", p.some10));
        } else if p.some10 >= t.cpu_some_busy {
            v.add(Level::Busy, format!("tasks waited for a CPU {:.0}% of the last 10 s", p.some10));
        }
    }
    if let Some(c) = h.cpu_pct.filter(|c| *c > t.cpu_busy) {
        v.add(Level::Busy, format!("CPU {c:.0}% busy"));
    } else if h.pressure.cpu.is_none()
        && let Some(l) = h.load1
    {
        // No PSI (macOS): the load average against the CPUs.
        let cpus = h.cpu_quota.unwrap_or(h.cpus as f64).max(1.0);
        if l > cpus * 1.5 {
            v.add(Level::Busy, format!("load {l:.1} on {cpus:.0} CPUs"));
        }
    }
    if let Some(p) = h.pressure.io.filter(|p| p.some10 >= t.io_some_busy) {
        v.add(Level::Busy, format!("tasks waited on disk IO {:.0}% of the last 10 s", p.some10));
    }
    // Disks.
    for d in &h.disks {
        let free = d.free_pct();
        let words = format!("{} {:.0}% full ({} free)", d.mount, 100.0 - free, size(d.avail));
        if free < t.disk_free_critical || (d.avail < 2 * GB && free < 10.0) {
            v.add(Level::Critical, words);
        } else if free < t.disk_free_strained || (d.avail < 10 * GB && free < 15.0) {
            v.add(Level::Strained, words);
        }
    }
    // A disk that will fill soon at the last week's rate: only from two days of history that a line fits well, so one
    // big build on a fresh install doesn't stop the machine taking work.
    for f in h.forecast.iter().flat_map(|f| &f.disks).filter(|f| f.span_hours >= 48 && f.fit >= 0.7) {
        let words = format!("{} will fill in about {} at the last week's rate", f.mount, days_words(f.days_to_full));
        if f.days_to_full < 1.0 {
            v.add(Level::Critical, words);
        } else if f.days_to_full < 3.0 {
            v.add(Level::Strained, words);
        }
    }
    (h.state, h.reasons) = v.finish();
    for b in &mut h.boundaries {
        judge_boundary(b, t);
    }
}

pub fn judge_boundary(b: &mut Boundary, t: &Thresholds) {
    let mut v = Verdict::new();
    if let (Some(m), Some(max)) = (b.mem_bytes, b.mem_max_bytes)
        && max > 0
    {
        let used = m as f64 * 100.0 / max as f64;
        let words = format!("memory {used:.0}% of its {} limit", size(max));
        if used >= 100.0 - t.memory_available_critical {
            v.add(Level::Critical, words);
        } else if used >= 100.0 - t.memory_available_strained {
            v.add(Level::Strained, words);
        }
    }
    if let Some(p) = b.memory_pressure.filter(|p| *p >= t.memory_some_strained) {
        v.add(Level::Strained, format!("tasks waited on memory {p:.0}% of the last 10 s"));
    }
    (b.state, b.reasons) = v.finish();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Disk, Pressure};

    fn host() -> Host {
        Host { mem_total: 8 * GB, mem_available: 4 * GB, cpus: 4, ..Default::default() }
    }

    #[test]
    fn a_quiet_machine_is_ok() {
        let mut h = host();
        judge(&mut h, &Thresholds::default());
        assert_eq!(h.state, "ok");
        assert!(h.reasons.is_empty());
    }

    #[test]
    fn memory_stalls_are_critical_and_listed_first() {
        let mut h = host();
        h.cpu_pct = Some(95.0);
        h.pressure.memory = Some(Pressure { some10: 40.0, full10: Some(22.0), ..Default::default() });
        judge(&mut h, &Thresholds::default());
        assert_eq!(h.state, "critical");
        assert_eq!(h.reasons[0], "everything stalled on memory 22% of the last 10 s");
        assert_eq!(h.reasons[1], "CPU 95% busy");
    }

    #[test]
    fn page_cache_isnt_a_problem_but_little_available_is() {
        let mut h = host();
        h.mem_available = GB / 2; // 6% free
        judge(&mut h, &Thresholds::default());
        assert_eq!(h.state, "strained");
        assert_eq!(h.reasons, vec!["memory 94% used (512 MB free)".to_string()]);
    }

    #[test]
    fn swap_counts_only_under_pressure() {
        let mut h = host();
        h.swap_total = GB;
        h.swap_used = GB * 9 / 10;
        judge(&mut h, &Thresholds::default());
        assert_eq!(h.state, "ok");
        h.pressure.memory = Some(Pressure { some10: 2.0, ..Default::default() });
        judge(&mut h, &Thresholds::default());
        assert_eq!(h.state, "critical");
        assert_eq!(h.reasons, vec!["swap 90% used and memory under pressure".to_string()]);
    }

    /// A 36 GB Mac with 18.5 GB of swap in use out of a 19.5 GB swap total macOS sized to fit.
    fn mac(level: &str) -> Host {
        let mb = 1024 * 1024;
        Host {
            os: "macos".into(),
            mem_total: 36 * GB,
            mem_available: 9 * GB,
            cpus: 14,
            swap_total: 19_968 * mb,
            swap_used: 18_944 * mb,
            mac_pressure: Some(level.into()),
            ..Default::default()
        }
    }

    #[test]
    fn mac_swap_left_from_earlier_doesnt_count() {
        let t = Thresholds::default();
        let mut h = mac("normal");
        h.swap_used = 40 * GB;
        h.swap_out_rate = Some(0);
        judge(&mut h, &t);
        assert_eq!(h.state, "ok", "{:?}", h.reasons);
        h.swap_out_rate = Some(8 * 1024 * 1024);
        judge(&mut h, &t);
        assert_eq!(h.state, "strained");
    }

    #[test]
    fn mac_swap_is_judged_against_ram_not_its_dynamic_total() {
        let t = Thresholds::default();
        let mut h = mac("normal");
        judge(&mut h, &t);
        assert_eq!(h.state, "busy");
        assert_eq!(h.reasons, vec!["swap is 0.5× RAM".to_string()]);

        h = mac("critical");
        judge(&mut h, &t);
        assert_eq!(h.state, "critical");
        assert_eq!(h.reasons[0], "macOS memory pressure is critical");

        h = mac("warn");
        judge(&mut h, &t);
        assert_eq!(h.state, "busy", "warn is everyday use on a Mac, not a shortage");
        assert!(h.reasons.iter().any(|r| r == "macOS memory pressure is elevated"), "{:?}", h.reasons);

        // A little swap, nearly all of its small total: fine.
        h = mac("normal");
        (h.swap_total, h.swap_used) = (2 * GB, 2 * GB - GB / 10);
        judge(&mut h, &t);
        assert_eq!(h.state, "ok");

        // The 35.0 of 35.8 GB seen before memory was freed: about RAM's size, still only busy at pressure level 1.
        h = mac("normal");
        (h.swap_total, h.swap_used) = (35_840 * 1024 * 1024, 35 * GB);
        judge(&mut h, &t);
        assert_eq!(h.state, "busy");

        // More swap than RAM: strained even while the kernel says normal.
        h = mac("normal");
        h.swap_used = 43 * GB;
        judge(&mut h, &t);
        assert_eq!(h.state, "strained");
        assert_eq!(h.reasons, vec!["swap is 1.2× RAM".to_string()]);
    }

    #[test]
    fn small_disks_are_judged_by_share_big_ones_by_room_left() {
        let mut h = host();
        h.disks = vec![
            Disk { mount: "/boot/efi".into(), device: "a".into(), total: GB / 2, avail: GB / 4 },
            Disk { mount: "/".into(), device: "b".into(), total: 100 * GB, avail: 9 * GB },
        ];
        judge(&mut h, &Thresholds::default());
        assert_eq!(h.state, "strained");
        assert_eq!(h.reasons, vec!["/ 91% full (9.0 GB free)".to_string()]);
    }

    #[test]
    fn a_forecast_counts_only_with_enough_history_and_a_good_fit() {
        use crate::model::{DiskForecast, Forecast};
        let f = |span, fit, days| Forecast {
            disks: vec![DiskForecast { mount: "/".into(), days_to_full: days, span_hours: span, fit }],
            ..Default::default()
        };
        let state = |fc| {
            let mut h = host();
            h.forecast = Some(fc);
            judge(&mut h, &Thresholds::default());
            (h.state, h.reasons)
        };
        assert_eq!(state(f(72, 0.95, 2.0)).0, "strained");
        assert_eq!(
            state(f(72, 0.95, 0.5)).1,
            vec!["/ will fill in about 12 hours at the last week's rate".to_string()]
        );
        assert_eq!(state(f(12, 0.95, 0.5)).0, "ok");
        assert_eq!(state(f(72, 0.3, 0.5)).0, "ok");
    }

    #[test]
    fn a_container_near_its_limit() {
        let mut b = Boundary { mem_bytes: Some(970), mem_max_bytes: Some(1000), ..Default::default() };
        judge_boundary(&mut b, &Thresholds::default());
        assert_eq!(b.state, "critical");
        let mut b = Boundary { mem_bytes: Some(500), mem_max_bytes: None, ..Default::default() };
        judge_boundary(&mut b, &Thresholds::default());
        assert_eq!(b.state, "ok");
    }

    #[test]
    fn thresholds_are_settings() {
        let t: Thresholds = serde_json::from_str(r#"{"cpu_busy": 50}"#).unwrap();
        assert_eq!(t.cpu_busy, 50.0);
        assert_eq!(t.disk_free_critical, 3.0);
        assert!(serde_json::from_str::<Thresholds>(r#"{"cpu": 1}"#).is_err());
    }
}
