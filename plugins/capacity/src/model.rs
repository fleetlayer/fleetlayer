//! What a `capacity.host` reading holds (`docs/plugins/capacity.md`): bytes as integers, percentages from 0 to 100.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Mem {
    pub total: u64,
    pub available: u64,
    pub swap_total: u64,
    pub swap_used: u64,
}

/// Linux pressure stall information: the share of the last 10 and 60 seconds in which some (or all) tasks waited.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pressure {
    pub some10: f64,
    pub some60: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full10: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full60: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Power {
    pub on_battery: bool,
    pub battery_pct: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PressureSet {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<Pressure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<Pressure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub io: Option<Pressure>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Disk {
    pub mount: String,
    pub device: String,
    pub total: u64,
    pub avail: u64,
}

impl Disk {
    pub fn free_pct(&self) -> f64 {
        if self.total == 0 { 100.0 } else { self.avail as f64 * 100.0 / self.total as f64 }
    }
}

/// Something inside the machine with its own limits: a VM, an LXC container, a Docker container, k3s's pods, a Unix
/// user's slice, the system's services.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Boundary {
    /// `vm`, `lxc`, `container`, `pods`, `user`, `slice` or `other` (the rest, summed).
    pub kind: String,
    pub id: String,
    pub name: String,
    /// Its CPU use as a share of the whole machine's.
    pub cpu_pct: Option<f64>,
    /// Its CPU limit, in CPUs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_quota: Option<f64>,
    pub mem_bytes: Option<u64>,
    pub mem_max_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swap_bytes: Option<u64>,
    /// Memory pressure, `some avg10`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_pressure: Option<f64>,
    pub state: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<String>,
}

/// One machine's figures: the `data` of a `capacity.host` reading, keyed by the machine's name.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Host {
    pub os: String,
    pub cpus: u32,
    pub cpu_quota: Option<f64>,
    pub cpu_pct: Option<f64>,
    pub iowait_pct: Option<f64>,
    pub load1: Option<f64>,
    pub mem_total: u64,
    pub mem_available: u64,
    /// `host`, or `cgroup` inside a container whose limit is lower than the host's memory.
    pub mem_limited_by: String,
    pub swap_total: u64,
    pub swap_used: u64,
    /// Bytes swapped out a second, over about the last minute: what hurts now, where swap used lags (macOS frees swap
    /// only as its pages are touched again, so it stays high long after the pressure is gone). None until the plugin
    /// has two looks a while apart, or where the system doesn't count swap-outs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swap_out_rate: Option<u64>,
    /// Bytes swapped out since the machine started, for the rate; not part of the reading.
    #[serde(skip)]
    pub swapped_out: Option<u64>,
    pub pressure: PressureSet,
    /// macOS memory pressure: `normal`, `warn` or `critical`.
    pub mac_pressure: Option<String>,
    pub disks: Vec<Disk>,
    pub power: Power,
    /// `ok`, `busy`, `strained` or `critical`.
    pub state: String,
    pub reasons: Vec<String>,
    pub boundaries: Vec<Boundary>,
    /// Seconds between samples.
    pub sampled_every: u64,
    /// Seconds between readings when nothing changes: a reader treats one older than about twice this as stale.
    #[serde(default)]
    pub publish_every: u64,
    /// From the plugin's own history (`history.rs`); None from `fleetlayer-capacity sample`, which keeps none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forecast: Option<Forecast>,
    /// The machine's threshold watches (`watches.rs`): `{name, state: tripped|clear, since, value}`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub watches: Vec<serde_json::Value>,
}

/// What the last week says is coming.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Forecast {
    /// Disks losing space, with the days until full at the last week's rate (within 60 days), soonest first.
    pub disks: Vec<DiskForecast>,
    pub week_peak_mem_pct: Option<f64>,
    pub week_peak_mem_pressure: Option<f64>,
    /// How many hourly samples the week had.
    pub samples: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskForecast {
    pub mount: String,
    pub days_to_full: f64,
    /// How many hours of history the fit covers (since the last clean-up).
    pub span_hours: u64,
    /// How well a straight line fits them (R², 0 to 1).
    pub fit: f64,
}
