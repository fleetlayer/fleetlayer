//! The control plane's own memory, for `/healthz`: its resident size and peak (`/proc/self/status`), and the limit
//! its container or service runs under where it can read one (cgroup v2 `memory.max`). Near the limit it's degraded,
//! so an uptime check warns before the kernel ends it (3 Dec 2026: killed at a 256 MiB pod limit, normally ~92 MiB).

use serde_json::{Value, json};

/// At this share of the limit, `/healthz` reports degraded.
const WARN_AT: f64 = 0.8;

/// Resident and peak resident size in bytes, from `/proc/self/status`'s `VmRSS` and `VmHWM` (kB).
fn rss(status: &str) -> (Option<u64>, Option<u64>) {
    let field = |name: &str| {
        status
            .lines()
            .find_map(|l| l.strip_prefix(name))
            .and_then(|rest| rest.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
            .map(|kb| kb * 1024)
    };
    (field("VmRSS:"), field("VmHWM:"))
}

/// A cgroup v2 `memory.max` in bytes; `max` (no limit) or anything unreadable is None.
fn limit(max: &str) -> Option<u64> {
    max.trim().parse().ok()
}

/// This process's cgroup's folder under `/sys/fs/cgroup`, from `/proc/self/cgroup`'s v2 line (`0::/path`).
fn cgroup_dir(cgroup: &str) -> Option<String> {
    let path = cgroup.lines().find_map(|l| l.strip_prefix("0::"))?;
    Some(format!("/sys/fs/cgroup{}", path.trim().trim_end_matches('/')))
}

fn mib(b: u64) -> u64 {
    b / (1024 * 1024)
}

/// What `/healthz` shows (`{rss, peak, limit}` in bytes, each null where unknown) and a problem near the limit.
fn assess(rss: Option<u64>, peak: Option<u64>, limit: Option<u64>) -> (Value, Option<String>) {
    let problem = match (rss, limit) {
        (Some(r), Some(l)) if l > 0 && r as f64 >= l as f64 * WARN_AT => Some(format!(
            "memory: {} MiB in use of the {} MiB limit (over {}%): the kernel ends the control plane at the limit",
            mib(r),
            mib(l),
            (WARN_AT * 100.0) as u64
        )),
        _ => None,
    };
    (json!({"rss": rss, "peak": peak, "limit": limit}), problem)
}

/// The control plane's memory now, and a problem when it's near its limit.
pub fn now() -> (Value, Option<String>) {
    let (rss, peak) = std::fs::read_to_string("/proc/self/status").map(|s| rss(&s)).unwrap_or((None, None));
    let limit = std::fs::read_to_string("/proc/self/cgroup")
        .ok()
        .and_then(|c| cgroup_dir(&c))
        .and_then(|d| std::fs::read_to_string(format!("{d}/memory.max")).ok())
        // In a container whose cgroup namespace hides the path, its own cgroup is the root.
        .or_else(|| std::fs::read_to_string("/sys/fs/cgroup/memory.max").ok())
        .and_then(|m| limit(&m));
    assess(rss, peak, limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_resident_size_and_the_limit() {
        let status = "Name:\tfleetlayer-control\nVmHWM:\t  120000 kB\nVmRSS:\t   94208 kB\nThreads:\t9\n";
        assert_eq!(rss(status), (Some(94208 * 1024), Some(120000 * 1024)));
        assert_eq!(limit("268435456\n"), Some(268435456));
        assert_eq!(limit("max\n"), None);
        assert_eq!(
            cgroup_dir("0::/kubepods/burstable/pod1/abc\n").as_deref(),
            Some("/sys/fs/cgroup/kubepods/burstable/pod1/abc")
        );
        assert_eq!(cgroup_dir("0::/\n").as_deref(), Some("/sys/fs/cgroup"));
    }

    #[test]
    fn near_the_limit_is_a_problem() {
        let mb = 1024 * 1024;
        let (v, p) = assess(Some(92 * mb), Some(100 * mb), Some(256 * mb));
        assert!(p.is_none());
        assert_eq!(v["limit"], 256 * mb);
        let (_, p) = assess(Some(210 * mb), None, Some(256 * mb));
        assert!(p.unwrap().contains("210 MiB in use of the 256 MiB limit"));
        assert!(assess(Some(900 * mb), None, None).1.is_none(), "no limit known: nothing to warn about");
        // Whatever the machine, reading it works and gives the resident size on Linux.
        let (v, _) = now();
        if cfg!(target_os = "linux") {
            assert!(v["rss"].as_u64().is_some_and(|r| r > 0), "{v}");
        }
    }
}
