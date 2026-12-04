//! Linux: the kernel's own files. `/proc/stat`, `/proc/meminfo`, `/proc/loadavg` and `/proc/pressure/*` for the
//! machine; the cgroup v2 tree under `/sys/fs/cgroup` for what runs inside it (Proxmox VMs and LXC containers, Docker
//! containers, k3s pods, each Unix user's slice); `/sys/class/power_supply` for a laptop's power. Every path is read
//! under a root, so the tests run on a folder of fixtures.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::model::{Boundary, Mem, Power, Pressure};

/// CPU time counters from the first line of `/proc/stat`, in clock ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CpuTimes {
    pub total: u64,
    pub idle: u64,
    pub iowait: u64,
}

/// `cpu  user nice system idle iowait irq softirq steal guest guest_nice`: guest time is already in user and nice, so
/// the total is the first eight.
pub fn parse_proc_stat(s: &str) -> Option<CpuTimes> {
    let line = s.lines().find(|l| l.starts_with("cpu "))?;
    let v: Vec<u64> = line.split_whitespace().skip(1).take(8).filter_map(|x| x.parse().ok()).collect();
    if v.len() < 5 {
        return None;
    }
    Some(CpuTimes { total: v.iter().sum(), idle: v[3], iowait: v[4] })
}

/// Busy and iowait percentages between two readings of the counters.
pub fn cpu_pct(prev: CpuTimes, now: CpuTimes) -> Option<(f64, f64)> {
    let total = now.total.checked_sub(prev.total)?;
    if total == 0 {
        return None;
    }
    let idle = now.idle.saturating_sub(prev.idle);
    let iowait = now.iowait.saturating_sub(prev.iowait);
    let busy = total.saturating_sub(idle + iowait);
    Some((pct(busy, total), pct(iowait, total)))
}

fn pct(a: u64, b: u64) -> f64 {
    if b == 0 { 0.0 } else { round1(a as f64 * 100.0 / b as f64) }
}

pub fn round1(f: f64) -> f64 {
    (f * 10.0).round() / 10.0
}

/// `/proc/vmstat`'s `pswpout`: pages swapped out since the machine started.
pub fn parse_pswpout(s: &str) -> Option<u64> {
    s.lines().find_map(|l| l.strip_prefix("pswpout ")).and_then(|v| v.trim().parse().ok())
}

/// The kernel's page size, which `/proc/vmstat` counts in (4 KiB on most machines, 16 or 64 KiB on some ARM ones).
fn page_size() -> u64 {
    nix::unistd::sysconf(nix::unistd::SysconfVar::PAGE_SIZE).ok().flatten().map_or(4096, |n| n.max(1) as u64)
}

/// `/proc/meminfo`, in bytes.
pub fn parse_meminfo(s: &str) -> Option<Mem> {
    let mut m: HashMap<&str, u64> = HashMap::new();
    for l in s.lines() {
        let Some((k, v)) = l.split_once(':') else { continue };
        if let Some(n) = v.split_whitespace().next().and_then(|n| n.parse::<u64>().ok()) {
            m.insert(k.trim(), n * 1024);
        }
    }
    let total = *m.get("MemTotal")?;
    // Kernels before 3.14 have no MemAvailable: free plus page cache is the old estimate.
    let available = m
        .get("MemAvailable")
        .copied()
        .unwrap_or_else(|| m.get("MemFree").copied().unwrap_or(0) + m.get("Cached").copied().unwrap_or(0));
    let swap_total = m.get("SwapTotal").copied().unwrap_or(0);
    let swap_free = m.get("SwapFree").copied().unwrap_or(0);
    Some(Mem { total, available, swap_total, swap_used: swap_total.saturating_sub(swap_free) })
}

/// The one-minute load average from `/proc/loadavg`.
pub fn parse_loadavg(s: &str) -> Option<f64> {
    s.split_whitespace().next()?.parse().ok()
}

/// A PSI file (`/proc/pressure/memory`, or a cgroup's `memory.pressure`):
/// `some avg10=0.00 avg60=0.00 avg300=0.00 total=0`, then a `full` line (none for the CPU on older kernels).
pub fn parse_pressure(s: &str) -> Option<Pressure> {
    let mut p = Pressure::default();
    let mut any = false;
    for l in s.lines() {
        let mut parts = l.split_whitespace();
        let which = parts.next();
        let mut avg10 = None;
        let mut avg60 = None;
        for kv in parts {
            match kv.split_once('=') {
                Some(("avg10", v)) => avg10 = v.parse::<f64>().ok(),
                Some(("avg60", v)) => avg60 = v.parse::<f64>().ok(),
                _ => {}
            }
        }
        match which {
            Some("some") => {
                p.some10 = avg10.unwrap_or(0.0);
                p.some60 = avg60.unwrap_or(0.0);
                any = true;
            }
            Some("full") => {
                p.full10 = avg10;
                p.full60 = avg60;
                any = true;
            }
            _ => {}
        }
    }
    any.then_some(p)
}

/// A cgroup's `cpu.max`: `max 100000` (no limit) or `200000 100000` (two CPUs). Answers CPUs.
pub fn parse_cpu_max(s: &str) -> Option<f64> {
    let mut it = s.split_whitespace();
    let quota = it.next()?;
    let period: f64 = it.next()?.parse().ok()?;
    if quota == "max" || period <= 0.0 {
        return None;
    }
    Some(round1(quota.parse::<f64>().ok()? / period))
}

/// A number from a cgroup file, None for `max` or no file.
fn read_num(path: &Path) -> Option<u64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// `usage_usec` from a cgroup's `cpu.stat`.
pub fn parse_cpu_stat_usage(s: &str) -> Option<u64> {
    s.lines().find_map(|l| l.strip_prefix("usage_usec ")?.trim().parse().ok())
}

/// A field from a cgroup's `memory.stat`.
pub fn memory_stat(s: &str, key: &str) -> Option<u64> {
    s.lines().find_map(|l| {
        let (k, v) = l.split_once(' ')?;
        (k == key).then(|| v.trim().parse().ok()).flatten()
    })
}

/// What the machine's own files say, before CPU deltas.
pub struct HostRead {
    pub cpu: Option<CpuTimes>,
    pub cpus: u32,
    pub cpu_quota: Option<f64>,
    pub load1: Option<f64>,
    pub mem: Mem,
    pub mem_limited_by: &'static str,
    /// Inside a container: its cgroup's CPU time (`usage_usec`), since `/proc/stat` shows the host's.
    pub cgroup_usage: Option<u64>,
    pub pressure_cpu: Option<Pressure>,
    pub pressure_memory: Option<Pressure>,
    pub pressure_io: Option<Pressure>,
    pub power: Power,
    /// Bytes swapped out since the machine started (`pswpout` in `/proc/vmstat`, in pages).
    pub swapped_out: Option<u64>,
}

pub struct Linux {
    pub root: PathBuf,
}

impl Linux {
    fn p(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    fn read(&self, rel: &str) -> Option<String> {
        std::fs::read_to_string(self.p(rel)).ok()
    }

    pub fn host(&self) -> Result<HostRead, String> {
        let meminfo = self.read("proc/meminfo").ok_or("can't read /proc/meminfo")?;
        let mut mem = parse_meminfo(&meminfo).ok_or("/proc/meminfo has no MemTotal")?;
        let cpu = self.read("proc/stat").as_deref().and_then(parse_proc_stat);
        let cpus = self
            .read("proc/stat")
            .map(|s| {
                s.lines()
                    .filter(|l| l.starts_with("cpu") && l.as_bytes().get(3).is_some_and(u8::is_ascii_digit))
                    .count() as u32
            })
            .filter(|n| *n > 0)
            .unwrap_or(1);
        // Inside a container with its own cgroup namespace, the namespace's root is the container: its limits, CPU
        // time and pressure are the machine's as far as anything running here is concerned. On a host, the root
        // cgroup has no memory.max file at all.
        let in_container = self.p("sys/fs/cgroup/memory.max").exists();
        let mut mem_limited_by = "host";
        if let Some(max) = read_num(&self.p("sys/fs/cgroup/memory.max"))
            && max < mem.total
        {
            let current = read_num(&self.p("sys/fs/cgroup/memory.current")).unwrap_or(0);
            let reclaimable =
                self.read("sys/fs/cgroup/memory.stat").and_then(|s| memory_stat(&s, "inactive_file")).unwrap_or(0);
            mem.total = max;
            mem.available = mem.available.min(max.saturating_sub(current.saturating_sub(reclaimable)));
            mem_limited_by = "cgroup";
        }
        let cpu_quota = self.read("sys/fs/cgroup/cpu.max").as_deref().and_then(parse_cpu_max);
        // PSI: the container's own files when there are some, else the machine's.
        let pressure = |kind: &str| {
            let own = in_container.then(|| self.read(&format!("sys/fs/cgroup/{kind}.pressure"))).flatten();
            own.or_else(|| self.read(&format!("proc/pressure/{kind}"))).as_deref().and_then(parse_pressure)
        };
        let cgroup_usage = in_container
            .then(|| self.read("sys/fs/cgroup/cpu.stat").as_deref().and_then(parse_cpu_stat_usage))
            .flatten();
        Ok(HostRead {
            cpu: if cgroup_usage.is_some() { None } else { cpu },
            cgroup_usage,
            cpus,
            cpu_quota,
            load1: self.read("proc/loadavg").as_deref().and_then(parse_loadavg),
            mem,
            mem_limited_by,
            pressure_cpu: pressure("cpu"),
            pressure_memory: pressure("memory"),
            pressure_io: pressure("io"),
            power: self.power(),
            swapped_out: self.read("proc/vmstat").as_deref().and_then(parse_pswpout).map(|pages| pages * page_size()),
        })
    }

    /// Mains online and batteries, from `/sys/class/power_supply/*/{type,online,capacity}`.
    pub fn power(&self) -> Power {
        let Ok(dir) = std::fs::read_dir(self.p("sys/class/power_supply")) else { return Power::default() };
        let mut mains_online = false;
        let mut battery = false;
        let mut battery_pct: Option<f64> = None;
        for e in dir.flatten() {
            let path = e.path();
            let kind = std::fs::read_to_string(path.join("type")).unwrap_or_default();
            match kind.trim() {
                "Mains" | "USB" => mains_online |= read_num(&path.join("online")) == Some(1),
                "Battery" => {
                    let scope = std::fs::read_to_string(path.join("scope")).unwrap_or_default();
                    // A mouse's or keyboard's battery says scope Device.
                    if scope.trim() != "Device" {
                        battery = true;
                        battery_pct = read_num(&path.join("capacity")).map(|c| c as f64).or(battery_pct);
                    }
                }
                _ => {}
            }
        }
        Power { on_battery: battery && !mains_online, battery_pct }
    }

    /// Each cgroup that stands for something a person knows: a VM, an LXC container, a Docker container, k3s's pods,
    /// a Unix user's slice, the system's services. CPU is the counter (`usage_usec`), turned into a share by the caller.
    pub fn boundaries(&self) -> Vec<(Boundary, Option<u64>)> {
        let cg = self.p("sys/fs/cgroup");
        let mut out = vec![];
        let mut add = |kind: &str, id: String, name: String, dir: PathBuf| {
            if !dir.join("memory.current").exists() && !dir.join("cpu.stat").exists() {
                return;
            }
            out.push(self.boundary(kind, id, name, &dir));
        };
        // Proxmox VMs: qemu.slice/<vmid>.scope, named in /etc/pve/qemu-server/<vmid>.conf.
        for (id, dir) in children(&cg.join("qemu.slice")) {
            if let Some(vmid) = id.strip_suffix(".scope") {
                let name = self.pve_name("qemu-server", vmid, "name");
                add("vm", vmid.to_string(), name, dir);
            }
        }
        // Proxmox LXC containers: lxc/<ctid>, named by hostname in /etc/pve/lxc/<ctid>.conf.
        for (id, dir) in children(&cg.join("lxc")) {
            if id.chars().all(|c| c.is_ascii_digit()) {
                let name = self.pve_name("lxc", &id, "hostname");
                add("lxc", id, name, dir);
            }
        }
        // Docker containers: system.slice/docker-<id>.scope.
        for (id, dir) in children(&cg.join("system.slice")) {
            if let Some(full) = id.strip_prefix("docker-").and_then(|x| x.strip_suffix(".scope")) {
                let short: String = full.chars().take(12).collect();
                add("container", short.clone(), short, dir);
            }
        }
        // k3s and Kubernetes pods, as one group (systemd driver: kubepods.slice; cgroupfs driver: kubepods).
        for k in ["kubepods.slice", "kubepods"] {
            let dir = cg.join(k);
            if dir.is_dir() {
                add("pods", "kubepods".into(), "Kubernetes pods".into(), dir);
                break;
            }
        }
        // Each Unix user's slice: what each user's agents and builds use.
        let users = self.users();
        for (id, dir) in children(&cg.join("user.slice")) {
            if let Some(uid) = id.strip_prefix("user-").and_then(|x| x.strip_suffix(".slice")) {
                let name = users.get(uid).cloned().unwrap_or_else(|| format!("uid {uid}"));
                add("user", uid.to_string(), name, dir);
            }
        }
        let system = cg.join("system.slice");
        if system.is_dir() {
            add("slice", "system".into(), "System services".into(), system);
        }
        out
    }

    fn boundary(&self, kind: &str, id: String, name: String, dir: &Path) -> (Boundary, Option<u64>) {
        // In use: page cache the kernel can drop (inactive files) isn't, or every container that reads files would
        // sit near its limit.
        let reclaimable = std::fs::read_to_string(dir.join("memory.stat"))
            .ok()
            .and_then(|s| memory_stat(&s, "inactive_file"))
            .unwrap_or(0);
        let mem = read_num(&dir.join("memory.current")).map(|m| m.saturating_sub(reclaimable));
        let max = read_num(&dir.join("memory.max"));
        let swap = read_num(&dir.join("memory.swap.current"));
        let pressure = std::fs::read_to_string(dir.join("memory.pressure")).ok().as_deref().and_then(parse_pressure);
        let usage = std::fs::read_to_string(dir.join("cpu.stat")).ok().as_deref().and_then(parse_cpu_stat_usage);
        let cpu_quota = std::fs::read_to_string(dir.join("cpu.max")).ok().as_deref().and_then(parse_cpu_max);
        (
            Boundary {
                kind: kind.into(),
                id,
                name,
                cpu_pct: None,
                cpu_quota,
                mem_bytes: mem,
                mem_max_bytes: max,
                swap_bytes: swap,
                memory_pressure: pressure.map(|p| p.some10),
                state: String::new(),
                reasons: vec![],
            },
            usage,
        )
    }

    fn pve_name(&self, dir: &str, id: &str, key: &str) -> String {
        self.read(&format!("etc/pve/{dir}/{id}.conf"))
            .and_then(|s| {
                s.lines()
                    .take_while(|l| !l.starts_with('['))
                    .find_map(|l| l.strip_prefix(&format!("{key}:")).map(|v| v.trim().to_string()))
            })
            .unwrap_or_else(|| id.to_string())
    }

    /// uid → user name, from `/etc/passwd`.
    fn users(&self) -> HashMap<String, String> {
        self.read("etc/passwd")
            .unwrap_or_default()
            .lines()
            .filter_map(|l| {
                let f: Vec<&str> = l.split(':').collect();
                (f.len() > 2).then(|| (f[2].to_string(), f[0].to_string()))
            })
            .collect()
    }
}

fn children(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    let mut v: Vec<(String, PathBuf)> = rd
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .collect();
    v.sort();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_counters_turn_into_percentages() {
        let a = parse_proc_stat("cpu  100 0 100 700 100 0 0 0 0 0\ncpu0 1 2 3 4 5\n").unwrap();
        let b = parse_proc_stat("cpu  200 0 200 1300 300 0 0 0 0 0\n").unwrap();
        assert_eq!(a, CpuTimes { total: 1000, idle: 700, iowait: 100 });
        // 1000 ticks: 200 busy, 600 idle, 200 iowait.
        assert_eq!(cpu_pct(a, b), Some((20.0, 20.0)));
        assert_eq!(cpu_pct(b, a), None);
    }

    #[test]
    fn swap_outs_from_vmstat() {
        assert_eq!(parse_pswpout("pgpgout 10\npswpin 3\npswpout 1234\npgfault 9\n"), Some(1234));
        assert_eq!(parse_pswpout("pswpin 3\n"), None);
    }

    #[test]
    fn meminfo_in_bytes() {
        let m = parse_meminfo(
            "MemTotal:        8000000 kB\nMemFree: 100 kB\nMemAvailable:    2000000 kB\nSwapTotal: 1000 kB\nSwapFree: 250 kB\n",
        )
        .unwrap();
        assert_eq!(m.total, 8_192_000_000);
        assert_eq!(m.available, 2_048_000_000);
        assert_eq!(m.swap_used, 750 * 1024);
    }

    #[test]
    fn pressure_lines() {
        let p = parse_pressure(
            "some avg10=12.50 avg60=3.00 avg300=1.00 total=99\nfull avg10=4.25 avg60=1.00 avg300=0.00 total=9\n",
        )
        .unwrap();
        assert_eq!((p.some10, p.some60, p.full10, p.full60), (12.5, 3.0, Some(4.25), Some(1.0)));
        let cpu = parse_pressure("some avg10=1.00 avg60=2.00 avg300=0.00 total=1\n").unwrap();
        assert_eq!(cpu.full10, None);
        assert!(parse_pressure("").is_none());
    }

    #[test]
    fn cgroup_files() {
        assert_eq!(parse_cpu_max("max 100000\n"), None);
        assert_eq!(parse_cpu_max("200000 100000\n"), Some(2.0));
        assert_eq!(parse_cpu_stat_usage("usage_usec 12345\nuser_usec 1\n"), Some(12345));
        assert_eq!(memory_stat("anon 5\ninactive_file 77\n", "inactive_file"), Some(77));
    }

    fn write(root: &Path, rel: &str, s: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, s).unwrap();
    }

    #[test]
    fn a_virtualisation_host_lists_its_vms_containers_and_users() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        write(r, "proc/meminfo", "MemTotal: 1000 kB\nMemAvailable: 500 kB\n");
        write(r, "proc/stat", "cpu  1 0 1 8 0 0 0 0 0 0\ncpu0 1\ncpu1 1\n");
        write(r, "sys/fs/cgroup/qemu.slice/120.scope/memory.current", "4096\n");
        write(r, "sys/fs/cgroup/qemu.slice/120.scope/memory.max", "max\n");
        write(r, "sys/fs/cgroup/qemu.slice/120.scope/cpu.stat", "usage_usec 500\n");
        write(r, "etc/pve/qemu-server/120.conf", "cores: 4\nname: runner\n[snapshot]\nname: old\n");
        write(r, "sys/fs/cgroup/lxc/117/memory.current", "2048\n");
        write(r, "sys/fs/cgroup/lxc/117/memory.max", "8192\n");
        write(r, "sys/fs/cgroup/lxc/117/memory.pressure", "some avg10=3.00 avg60=0 avg300=0 total=0\n");
        write(r, "sys/fs/cgroup/lxc/117/memory.stat", "anon 1000\ninactive_file 48\n");
        write(r, "etc/pve/lxc/117.conf", "hostname: search\n");
        write(r, "sys/fs/cgroup/lxc.monitor.117/memory.current", "1\n");
        write(r, "sys/fs/cgroup/user.slice/user-1001.slice/memory.current", "100\n");
        write(r, "etc/passwd", "root:x:0:0::/root:/bin/sh\nalice:x:1001:1001::/home/alice:/bin/bash\n");
        write(r, "sys/fs/cgroup/system.slice/memory.current", "300\n");
        write(r, "sys/fs/cgroup/system.slice/docker-0123456789abcdef.scope/memory.current", "50\n");
        let l = Linux { root: r.to_path_buf() };
        let host = l.host().unwrap();
        assert_eq!(host.cpus, 2);
        assert_eq!(host.mem_limited_by, "host");
        let b = l.boundaries();
        let names: Vec<(&str, &str, &str)> =
            b.iter().map(|(b, _)| (b.kind.as_str(), b.id.as_str(), b.name.as_str())).collect();
        assert_eq!(
            names,
            vec![
                ("vm", "120", "runner"),
                ("lxc", "117", "search"),
                ("container", "0123456789ab", "0123456789ab"),
                ("user", "1001", "alice"),
                ("slice", "system", "System services"),
            ]
        );
        let lxc = &b[1].0;
        assert_eq!((lxc.mem_bytes, lxc.mem_max_bytes, lxc.memory_pressure), (Some(2000), Some(8192), Some(3.0)));
        assert_eq!(b[0].1, Some(500));
    }

    #[test]
    fn inside_a_container_its_cgroup_limit_is_the_machine() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        write(r, "proc/meminfo", "MemTotal: 16000000 kB\nMemAvailable: 12000000 kB\n");
        write(r, "sys/fs/cgroup/memory.max", "4000000000\n");
        write(r, "sys/fs/cgroup/memory.current", "3000000000\n");
        write(r, "sys/fs/cgroup/memory.stat", "inactive_file 500000000\n");
        write(r, "sys/fs/cgroup/cpu.max", "200000 100000\n");
        write(r, "sys/fs/cgroup/cpu.stat", "usage_usec 777\n");
        write(
            r,
            "sys/fs/cgroup/memory.pressure",
            "some avg10=7.00 avg60=1 avg300=0 total=0\nfull avg10=1.00 avg60=0 avg300=0 total=0\n",
        );
        write(r, "proc/pressure/memory", "some avg10=50.00 avg60=1 avg300=0 total=0\n");
        write(r, "proc/stat", "cpu  1 0 1 8 0 0 0 0 0 0\n");
        let h = Linux { root: r.to_path_buf() }.host().unwrap();
        assert_eq!(h.mem.total, 4_000_000_000);
        assert_eq!(h.mem.available, 1_500_000_000);
        assert_eq!(h.mem_limited_by, "cgroup");
        assert_eq!(h.cpu_quota, Some(2.0));
        // The container's own CPU time and pressure, not the host's.
        assert_eq!((h.cpu, h.cgroup_usage), (None, Some(777)));
        assert_eq!(h.pressure_memory.map(|p| p.some10), Some(7.0));
    }

    #[test]
    fn a_laptop_on_battery() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        write(r, "sys/class/power_supply/AC/type", "Mains\n");
        write(r, "sys/class/power_supply/AC/online", "0\n");
        write(r, "sys/class/power_supply/BAT0/type", "Battery\n");
        write(r, "sys/class/power_supply/BAT0/capacity", "54\n");
        write(r, "sys/class/power_supply/hidpp_battery_0/type", "Battery\n");
        write(r, "sys/class/power_supply/hidpp_battery_0/scope", "Device\n");
        let p = Linux { root: r.to_path_buf() }.power();
        assert!(p.on_battery);
        assert_eq!(p.battery_pct, Some(54.0));
        write(r, "sys/class/power_supply/AC/online", "1\n");
        assert!(!Linux { root: r.to_path_buf() }.power().on_battery);
    }
}
