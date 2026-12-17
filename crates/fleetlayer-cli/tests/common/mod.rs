//! What the CLI's end-to-end tests share.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The folder of the binaries this build made, once each of `bins` is there and no older than its sources.
/// `cargo test` rebuilds only the binary under test (`fleetlayer`), never the node, the control plane or a plugin,
/// and an old one fails in strange ways (an old node doesn't know a newer first line). `scripts/on-dev test` builds
/// them all first; this catches a run that didn't.
///
/// Checked once per test binary, then remembered: a test's cleanup (stopping the services it started, in a `Drop`)
/// calls this too, and a check that failed there while the test was already failing would turn the test's own message
/// into "panic in a destructor during cleanup".
pub fn bin_dir(bins: &[&str]) -> PathBuf {
    static CHECKED: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    CHECKED.get_or_init(|| check_bin_dir(bins)).clone()
}

fn check_bin_dir(bins: &[&str]) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_BIN_EXE_fleetlayer")).parent().unwrap().to_path_buf();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let shared =
        newest(&root.join("crates/fleetlayer-protocol/src")).max(newest(&root.join("crates/fleetlayer-plugin/src")));
    for b in bins {
        let path = dir.join(b);
        assert!(path.is_file(), "{b} isn't built next to fleetlayer: run `cargo build --workspace --bins` first");
        let own = [
            root.join("crates").join(b).join("src"),
            root.join("plugins").join(b.trim_start_matches("fleetlayer-")).join("src"),
        ];
        let src = own.iter().find(|p| p.is_dir()).unwrap_or_else(|| panic!("where are {b}'s sources?"));
        let built = std::fs::metadata(&path).and_then(|m| m.modified()).unwrap();
        assert!(
            built >= newest(src).max(shared),
            "{b} is older than its sources: run `cargo build --workspace --bins` first"
        );
    }
    dir
}

/// The newest change under `dir`, leaving out test-only files (`tests.rs`, `tests/`, `*_tests.rs` such as
/// `sessions_tests.rs`): cargo doesn't relink a binary when only those change, so counting them would call a fresh
/// binary old (after switching branches, or after editing only a test).
fn newest(dir: &Path) -> SystemTime {
    let mut t = SystemTime::UNIX_EPOCH;
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if matches!(name, "tests.rs" | "tests") || name.ends_with("_tests.rs") {
            continue;
        }
        let m = if p.is_dir() { newest(&p) } else { e.metadata().and_then(|m| m.modified()).unwrap_or(t) };
        t = t.max(m);
    }
    t
}

/// One node a test waits on: its home folder, and how to run `fleetlayer --json status` as it.
#[allow(dead_code, reason = "not every test waits for a node to link")]
pub type Node<'a> = (&'a Path, &'a dyn Fn() -> std::process::Output);

/// How long a test waits for its nodes to link. Generous: a loaded CI runner starts a control plane and a node in a
/// few seconds, but some runs take much longer (sc-11795).
#[allow(dead_code, reason = "not every test waits for a node to link")]
pub const LINK_SECS: u64 = 60;

/// Wait for every one of `nodes` to link to its control plane (its status says `control.connected`), for up to
/// [`LINK_SECS`]. On a timeout the test fails with each node's status and the tails of every log under its state
/// folder (the node's, the control plane's, the plugins'), since a bare "timed out waiting for the node to link" says
/// nothing about why (sc-9551, sc-11795).
#[allow(dead_code, reason = "not every test waits for a node to link")]
pub fn wait_linked(what: &str, nodes: &[Node]) {
    wait_linked_showing(what, nodes, &[]);
}

/// [`wait_linked`], with the logs of `also` on a timeout too: a home that runs the control plane but none of `nodes`
/// (a hub a node joins, the machine a plane moved to), whose plane's log says why a link was refused.
#[allow(dead_code, reason = "not every test waits for a node to link")]
pub fn wait_linked_showing(what: &str, nodes: &[Node], also: &[&Path]) {
    let linked = |status: &dyn Fn() -> std::process::Output| {
        serde_json::from_slice::<serde_json::Value>(&status().stdout).is_ok_and(|s| s["control"]["connected"] == true)
    };
    let until = std::time::Instant::now() + std::time::Duration::from_secs(LINK_SECS);
    while std::time::Instant::now() < until {
        if nodes.iter().all(|(_, status)| linked(*status)) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    let mut why = String::new();
    let homes = nodes.iter().map(|(home, status)| (*home, Some(status))).chain(also.iter().map(|h| (*h, None)));
    for (home, status) in homes {
        let said = status.map_or("(runs no node waited on)".to_string(), |status| {
            let out = status();
            format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
        });
        why.push_str(&format!("\n=== {}: status {said}", home.display()));
        for log in logs(&home.join(".local/state"), 4) {
            let text = String::from_utf8_lossy(&std::fs::read(&log).unwrap_or_default()).into_owned();
            let lines: Vec<&str> = text.lines().collect();
            let tail = lines[lines.len().saturating_sub(25)..].join("\n");
            why.push_str(&format!("\n--- {} ---\n{tail}", log.display()));
        }
    }
    panic!("timed out waiting for {what} after {LINK_SECS}s{why}");
}

/// Every `.log` file under `dir`, `depth` folders down at most.
#[allow(dead_code, reason = "not every test waits for a node to link")]
fn logs(dir: &Path, depth: usize) -> Vec<PathBuf> {
    let mut found = vec![];
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() && depth > 0 {
            found.extend(logs(&path, depth - 1));
        } else if path.extension().is_some_and(|e| e == "log") {
            found.push(path);
        }
    }
    found.sort();
    found
}

/// A free port for a test's control plane or service, that nothing else is given while this test binary runs (sc-11263,
/// and 9 Dec 2026's restart flake: a plane found `127.0.0.1:36179` taken, and the node got another test's plane).
///
/// - It's below the kernel's ephemeral range (`ip_local_port_range`, 32768 and up on Linux; 49152 on a Mac), which
///   both `bind(0)` and outgoing connections draw from, so neither hands it to someone else.
/// - It's claimed across every test binary on the machine: an exclusive lock on a file named after it in the temp
///   folder, held until this binary exits (the kernel lets go of it then, however the binary ends). So two binaries
///   running side by side never pick the same port, and a plane that restarts finds its port still its own.
#[allow(dead_code, reason = "not every test starts a service")]
pub fn free_port() -> u16 {
    loop {
        let port = candidate_port();
        if bindable(port) && claim(port) {
            return port;
        }
    }
}

/// [`free_port`], with the port after it free and claimed too: a moved control plane listens on `--port` and takes the
/// next one for its hooks.
#[allow(dead_code, reason = "not every test starts a service")]
pub fn free_port_pair() -> u16 {
    loop {
        let port = candidate_port();
        // A port claimed whose next one isn't stays claimed, unused: it's one of thousands.
        if bindable(port) && bindable(port + 1) && claim(port) && claim(port + 1) {
            return port;
        }
    }
}

#[allow(dead_code, reason = "not every test starts a service")]
fn bindable(port: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
}

/// A port between 10000 and the start of the kernel's ephemeral range, picked at random.
#[allow(dead_code, reason = "not every test starts a service")]
fn candidate_port() -> u16 {
    use std::hash::BuildHasher;
    let low: u16 = std::fs::read_to_string("/proc/sys/net/ipv4/ip_local_port_range")
        .ok()
        .and_then(|r| r.split_whitespace().next()?.parse().ok())
        .filter(|&l: &u16| l > 12_000)
        .unwrap_or(32_768);
    let r = std::collections::hash_map::RandomState::new().hash_one((std::process::id(), std::time::Instant::now()));
    10_000 + u16::try_from(r % u64::from(low - 1 - 10_000)).unwrap()
}

/// Whether `port` is now this test binary's: no other binary on the machine holds its lock file, and no test of this
/// one was given it. The lock is held until the binary exits.
#[allow(dead_code, reason = "not every test starts a service")]
fn claim(port: u16) -> bool {
    static HELD: std::sync::Mutex<Vec<(u16, std::fs::File)>> = std::sync::Mutex::new(Vec::new());
    let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    if held.iter().any(|(p, _)| *p == port) {
        return false;
    }
    let dir = std::env::temp_dir().join("fleetlayer-test-ports");
    let _ = std::fs::create_dir_all(&dir);
    let Ok(file) =
        std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join(port.to_string()))
    else {
        return false;
    };
    if file.try_lock().is_err() {
        return false;
    }
    held.push((port, file));
    true
}
