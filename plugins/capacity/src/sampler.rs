//! One look at the machine: its CPU (as a share since the last look), memory, swap, pressure, disks, power and the
//! boundaries inside it, judged into one state.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::linux::{CpuTimes, Linux, cpu_pct, round1};
use crate::model::{Boundary, Host, PressureSet};
use crate::state::{Thresholds, judge};
use crate::{disks, macos};

/// The most boundaries a reading carries, the largest by memory first; the rest are summed into one.
pub const MAX_BOUNDARIES: usize = 40;

/// A command that takes longer than this is stopped and counts as failed.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(8);

pub async fn run(cmd: &str, args: &[&str]) -> Result<String, String> {
    let child =
        tokio::process::Command::new(cmd).args(args).stdin(std::process::Stdio::null()).kill_on_drop(true).output();
    match tokio::time::timeout(COMMAND_TIMEOUT, child).await {
        Err(_) => Err(format!("{cmd} {} took over {}s", args.join(" "), COMMAND_TIMEOUT.as_secs())),
        Ok(Err(e)) => Err(format!("{cmd}: {e}")),
        Ok(Ok(o)) if !o.status.success() => {
            Err(format!("{cmd} {}: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim()))
        }
        Ok(Ok(o)) => Ok(String::from_utf8_lossy(&o.stdout).into_owned()),
    }
}

pub struct Sampler {
    pub os: &'static str,
    pub thresholds: Thresholds,
    pub every: Duration,
    /// Linux reads files, some of which (`/etc/pve` on a FUSE file system) can block: they run on a blocking thread,
    /// one look at a time.
    linux: Arc<Mutex<LinuxSampler>>,
    /// The plugin's own history, for forecasts; None for a one-off look.
    pub history: Option<crate::history::History>,
}

impl Sampler {
    pub fn new(boundaries: bool, thresholds: Thresholds, every: Duration) -> Sampler {
        Sampler {
            os: std::env::consts::OS,
            thresholds,
            every,
            linux: Arc::new(Mutex::new(LinuxSampler::new(Linux { root: PathBuf::from("/") }, boundaries))),
            history: None,
        }
    }

    pub async fn sample(&mut self) -> Result<Host, String> {
        let mut h = match self.os {
            "linux" => {
                let st = self.linux.clone();
                let look = tokio::task::spawn_blocking(move || {
                    let mut g =
                        st.try_lock().map_err(|_| "the previous look is still stuck reading the machine's files")?;
                    g.sample()
                });
                match tokio::time::timeout(COMMAND_TIMEOUT, look).await {
                    Err(_) => {
                        return Err(format!("reading the machine's files took over {}s", COMMAND_TIMEOUT.as_secs()));
                    }
                    Ok(Err(e)) => return Err(format!("the look failed: {e}")),
                    Ok(Ok(r)) => r?,
                }
            }
            "macos" => self.sample_macos().await?,
            other => return Err(format!("{other} isn't supported yet (Linux and macOS are)")),
        };
        h.os = self.os.into();
        h.sampled_every = self.every.as_secs();
        // Disks: a df that fails leaves the rest of the look standing.
        match run("df", &["-P", "-k", "-l"]).await {
            Ok(s) => {
                let read_only = read_only_mounts(self.os).await;
                h.disks = disks::parse_df(&s, &read_only);
            }
            Err(e) => tracing::warn!("df: {e}"),
        }
        if let Some(hist) = &mut self.history {
            let now = jiff::Timestamp::now();
            hist.record(&h, now);
            h.forecast = Some(hist.forecast(&h, now));
        }
        judge(&mut h, &self.thresholds);
        Ok(h)
    }

    async fn sample_macos(&mut self) -> Result<Host, String> {
        let sysctl = |name: &'static str| async move { run("sysctl", &["-n", name]).await };
        let cpus: u32 = sysctl("hw.ncpu").await?.trim().parse().map_err(|e| format!("hw.ncpu: {e}"))?;
        let total: u64 = sysctl("hw.memsize").await?.trim().parse().map_err(|e| format!("hw.memsize: {e}"))?;
        let available = macos::parse_vm_stat_available(&run("vm_stat", &[]).await?).ok_or("vm_stat: no page size")?;
        let (swap_total, swap_used) =
            sysctl("vm.swapusage").await.ok().as_deref().and_then(macos::parse_swapusage).unwrap_or((0, 0));
        let load1 = sysctl("vm.loadavg").await.ok().as_deref().and_then(macos::parse_loadavg);
        let mac_pressure = sysctl("kern.memorystatus_vm_pressure_level")
            .await
            .ok()
            .as_deref()
            .and_then(macos::pressure_word)
            .map(str::to_string);
        let cpu_pct =
            run("iostat", &["-n", "0", "-c", "2", "-w", "1"]).await.ok().as_deref().and_then(macos::parse_iostat_busy);
        let power = run("pmset", &["-g", "batt"]).await.map(|s| macos::parse_pmset(&s)).unwrap_or_default();
        Ok(Host {
            cpus,
            cpu_pct,
            load1,
            mem_total: total,
            mem_available: available.min(total),
            mem_limited_by: "host".into(),
            swap_total,
            swap_used,
            mac_pressure,
            power,
            ..Default::default()
        })
    }
}

/// Read-only mounts (a mounted disk image, an ISO, a snap): always full, never filling. Linux from `/proc/mounts`,
/// macOS from `mount`.
async fn read_only_mounts(os: &str) -> HashSet<String> {
    match os {
        "linux" => std::fs::read_to_string("/proc/mounts").map(|s| disks::read_only_linux(&s)).unwrap_or_default(),
        "macos" => run("mount", &[]).await.map(|s| disks::read_only_macos(&s)).unwrap_or_default(),
        _ => HashSet::new(),
    }
}

/// What a Linux look needs to keep between looks: counters, to turn into shares.
pub struct LinuxSampler {
    pub linux: Linux,
    boundaries: bool,
    prev_cpu: Option<CpuTimes>,
    prev_cgroup: Option<u64>,
    prev_usage: HashMap<String, u64>,
    prev_at: Option<Instant>,
}

impl LinuxSampler {
    pub fn new(linux: Linux, boundaries: bool) -> LinuxSampler {
        LinuxSampler { linux, boundaries, prev_cpu: None, prev_cgroup: None, prev_usage: HashMap::new(), prev_at: None }
    }

    pub fn sample(&mut self) -> Result<Host, String> {
        let r = self.linux.host()?;
        let now = Instant::now();
        let elapsed = self.prev_at.map(|t| now.duration_since(t).as_secs_f64());
        let machine_cpus = r.cpu_quota.unwrap_or(r.cpus as f64).max(1.0);
        let (mut cpu_pct, mut iowait_pct) = match (self.prev_cpu, r.cpu) {
            (Some(a), Some(b)) => cpu_pct(a, b).map_or((None, None), |(c, w)| (Some(c), Some(w))),
            _ => (None, None),
        };
        // Inside a container: its own CPU time against its limit (or the CPUs it sees).
        if let (Some(u), Some(prev), Some(secs)) = (r.cgroup_usage, self.prev_cgroup, elapsed)
            && secs > 0.0
            && u >= prev
        {
            cpu_pct = Some(share(u - prev, secs, machine_cpus));
            iowait_pct = None;
        }
        self.prev_cpu = r.cpu;
        self.prev_cgroup = r.cgroup_usage;
        let mut h = Host {
            cpus: r.cpus,
            cpu_quota: r.cpu_quota,
            cpu_pct,
            iowait_pct,
            load1: r.load1,
            mem_total: r.mem.total,
            mem_available: r.mem.available,
            mem_limited_by: r.mem_limited_by.into(),
            swap_total: r.mem.swap_total,
            swap_used: r.mem.swap_used,
            pressure: PressureSet { cpu: r.pressure_cpu, memory: r.pressure_memory, io: r.pressure_io },
            power: r.power,
            ..Default::default()
        };
        if self.boundaries {
            let mut next = HashMap::new();
            let mut list = vec![];
            for (mut b, usage) in self.linux.boundaries() {
                let key = format!("{}/{}", b.kind, b.id);
                if let Some(u) = usage {
                    if let (Some(prev), Some(secs)) = (self.prev_usage.get(&key), elapsed)
                        && secs > 0.0
                        && u >= *prev
                    {
                        b.cpu_pct = Some(share(u - prev, secs, machine_cpus));
                    }
                    next.insert(key, u);
                }
                list.push(b);
            }
            self.prev_usage = next;
            h.boundaries = cap(list);
        }
        self.prev_at = Some(now);
        Ok(h)
    }
}

/// CPU microseconds used over `secs`, as a share of `cpus`.
fn share(usec: u64, secs: f64, cpus: f64) -> f64 {
    round1((usec as f64 / 1e6 / secs * 100.0 / cpus).min(100.0))
}

/// The largest boundaries by memory, the rest summed into one `other`.
pub fn cap(mut list: Vec<Boundary>) -> Vec<Boundary> {
    if list.len() <= MAX_BOUNDARIES {
        return list;
    }
    list.sort_by_key(|b| std::cmp::Reverse(b.mem_bytes.unwrap_or(0)));
    let rest = list.split_off(MAX_BOUNDARIES - 1);
    let mut other = Boundary {
        kind: "other".into(),
        id: "other".into(),
        name: format!("{} more", rest.len()),
        ..Default::default()
    };
    other.mem_bytes = Some(rest.iter().filter_map(|b| b.mem_bytes).sum());
    other.cpu_pct = Some(round1(rest.iter().filter_map(|b| b.cpu_pct).sum()));
    list.push(other);
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rest_is_summed() {
        let list: Vec<Boundary> = (0..50)
            .map(|i| Boundary {
                kind: "lxc".into(),
                id: i.to_string(),
                mem_bytes: Some(i),
                cpu_pct: Some(1.0),
                ..Default::default()
            })
            .collect();
        let c = cap(list);
        assert_eq!(c.len(), MAX_BOUNDARIES);
        assert_eq!(c[0].id, "49");
        let other = c.last().unwrap();
        assert_eq!(other.name, "11 more");
        assert_eq!(other.mem_bytes, Some((0..11).sum()));
        assert_eq!(other.cpu_pct, Some(11.0));
    }

    #[tokio::test]
    async fn a_command_that_fails_says_why() {
        let e = run("sh", &["-c", "echo nope >&2; exit 3"]).await.unwrap_err();
        assert!(e.contains("nope"), "{e}");
    }
}
