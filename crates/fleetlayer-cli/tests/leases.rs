//! Leases end to end (sc-8800): a real control plane and a node running the leases authority, as background processes.
//! A waiter killed outright leaves the line within seconds; a waiter keeps its place while the authority's node
//! restarts; a holder killed outright releases its lease, and the waiter gets it; a waiter stopped with SIGTERM or
//! SIGHUP withdraws its request and exits 143 or 129.
//!
//! The other programs come from the same build: `cargo build --workspace --bins` before the tests (CI does).

#![cfg(unix)]

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

fn bin_dir() -> PathBuf {
    common::bin_dir(&["fleetlayer-control", "fleetlayer-node", "fleetlayer-leases"])
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn wait_until(what: &str, secs: u64, mut f: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < until {
        if f() {
            return;
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    panic!("timed out waiting for {what}");
}

struct Machine {
    home: PathBuf,
    instance: String,
}

impl Machine {
    fn new(root: &Path, name: &str) -> Machine {
        let home = root.join(name);
        std::fs::create_dir_all(&home).unwrap();
        // Unique to this test's folder: tests run side by side, each with a machine called hub, and an instance shared
        // between them would have node_fds count the other test's node too (it failed so once in a full run).
        let dir = root.file_name().unwrap_or_default().to_string_lossy();
        let tag = &dir[dir.len().saturating_sub(6)..];
        Machine { home, instance: format!("leases-{name}-{tag}") }
    }

    fn command(&self, program: &str) -> Command {
        let dir = bin_dir();
        let mut c = Command::new(dir.join(program));
        c.env("HOME", &self.home)
            .env("FLEETLAYER_INSTANCE", &self.instance)
            .env("FLEETLAYER_MOVE_SERVICES", "process")
            .env("PATH", format!("{}:/usr/bin:/bin", dir.display()))
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_RUNTIME_DIR")
            .env_remove("FLEETLAYER_CONFIG")
            .env_remove("FLEETLAYER_SOCKET")
            .env_remove("FLEETLAYER_WHY")
            .env_remove("FLEETLAYER_PERSON")
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .env_remove("FLEETLAYER_SESSION_ADDRESS")
            .env_remove("HERDR_PANE_ID")
            .current_dir(&self.home);
        c
    }

    fn fleetlayer(&self, args: &[&str]) -> Output {
        self.command("fleetlayer").args(args).output().unwrap()
    }

    fn control_cli(&self, args: &[&str]) -> Output {
        self.command("fleetlayer-control")
            .arg("--config")
            .arg(self.home.join(".config/fleetlayer/control.yaml"))
            .args(args)
            .output()
            .unwrap()
    }

    fn write(&self, rel: &str, text: &str) {
        use std::os::unix::fs::PermissionsExt;
        let p = self.home.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    /// Start or stop a service. A stop never panics: it runs in `Drop`, where a panic while the test is already
    /// failing aborts the whole run ("panic in a destructor during cleanup") and hides the test's own message.
    fn service(&self, verb: &str, component: &str) {
        let out = self.command("fleetlayer").args(["move-receive", "service", verb, component]).output();
        if verb == "start" {
            let out = out.unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        }
    }

    /// Wait for the node to link, or fail with why: its status (the last error linking) and the end of the node's and
    /// the control plane's logs (sc-9551: a flaky "timed out waiting for the node to link" said nothing more).
    fn wait_linked(&self, what: &str, secs: u64) {
        let until = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < until {
            if self.linked() {
                return;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        let status = String::from_utf8_lossy(&self.fleetlayer(&["--json", "status"]).stdout).into_owned();
        let run = self.home.join(".local/state/fleetlayer/run");
        let mut logs = String::new();
        for entry in std::fs::read_dir(&run).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "log") {
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                let tail: Vec<&str> = text.lines().rev().take(20).collect::<Vec<_>>().into_iter().rev().collect();
                logs.push_str(&format!("\n--- {} ---\n{}", path.display(), tail.join("\n")));
            }
        }
        panic!("timed out waiting for {what} after {secs}s\nstatus: {status}{logs}");
    }

    fn linked(&self) -> bool {
        let out = self.fleetlayer(&["--json", "status"]);
        serde_json::from_slice::<serde_json::Value>(&out.stdout).is_ok_and(|s| s["control"]["connected"] == true)
    }

    fn control(&self, port: u16) {
        let h = self.home.display();
        self.write(".local/state/fleetlayer/control/admin-token", &"a".repeat(64));
        self.write(".local/state/fleetlayer/control/audit-key", &"k".repeat(64));
        self.write(
            ".config/fleetlayer/control.yaml",
            &format!(
                "db: {h}/.local/state/fleetlayer/control/control.db\nlisten: 127.0.0.1:{port}\nhooks_listen: 127.0.0.1:{}\nadmin_token_file: {h}/.local/state/fleetlayer/control/admin-token\naudit_key_file: {h}/.local/state/fleetlayer/control/audit-key\n",
                free_port()
            ),
        );
    }

    fn node(&self, name: &str, port: u16, token: &str, rest: &str) {
        let h = self.home.display();
        self.write(".config/fleetlayer/node-token", token);
        self.write(
            ".config/fleetlayer/node.yaml",
            &format!(
                "name: {name}\nskills: false\ncontrol:\n  url: \"ws://127.0.0.1:{port}/v1/link\"\n  token_file: {h}/.config/fleetlayer/node-token\n{rest}"
            ),
        );
    }
}

const NODE: &str = r#"plugins:
  - name: leases
    command: fleetlayer-leases
    grants: [fleet.query, message.send, reading.publish]
tools:
  - name: leases
    command: fleetlayer-leases
    args: [serve, --caller, "{caller}"]
    allow: ["*"]
    check_calls: true
"#;

struct Fleet {
    _root: tempfile::TempDir,
    hub: Machine,
    children: Vec<std::process::Child>,
}

impl Drop for Fleet {
    fn drop(&mut self) {
        for c in &mut self.children {
            let _ = c.kill();
        }
        self.hub.service("stop", "node");
        self.hub.service("stop", "control");
    }
}

/// The kind's holders and waiters, by reason.
fn line(m: &Machine) -> Option<(Vec<String>, Vec<String>)> {
    let o = m.fleetlayer(&["--json", "lease", "list", "--at", "leases@hub"]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).ok()?;
    let k = v["kinds"].as_array()?.iter().find(|k| k["name"] == "build")?.clone();
    let reasons = |f: &str| -> Vec<String> {
        k[f].as_array().into_iter().flatten().filter_map(|l| l["reason"].as_str().map(str::to_string)).collect()
    };
    Some((reasons("held"), reasons("waiting")))
}

fn kill9(c: &std::process::Child) {
    let _ = Command::new("kill").args(["-9", &c.id().to_string()]).status();
}

#[test]
fn a_dead_waiter_leaves_the_line_and_a_waiter_keeps_its_place_through_a_restart() {
    let root = tempfile::Builder::new().prefix("flleases").tempdir().unwrap();
    let mut f = Fleet { hub: Machine::new(root.path(), "hub"), children: vec![], _root: root };
    let port = free_port();
    f.hub.control(port);
    let o = f.hub.control_cli(&["node", "add", "hub", "--no-owner"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let token = String::from_utf8(o.stdout).unwrap().trim().to_string();
    f.hub.node("hub", port, &token, NODE);
    f.hub.write(
        ".config/fleetlayer/leases.yaml",
        "kinds:\n  build:\n    slots: 1\n    ttl: 1h\n  merge:\n    slots: 1\n    per: repo\n    payload:\n      required: [repo]\n      fields:\n        repo: '[a-z0-9_/-]{1,80}'\n",
    );
    f.hub.write("policy.yaml", "version: 2\ndefault: allow\nask: []\n");
    let o = f.hub.control_cli(&["acl", "apply", f.hub.home.join("policy.yaml").to_str().unwrap()]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    f.hub.service("start", "control");
    f.hub.service("start", "node");
    f.hub.wait_linked("the node to link", 30);
    wait_until("the authority to answer", 60, || line(&f.hub).is_some());
    let run = |m: &Machine, reason: &str, cmd: &[&str]| {
        let mut args = vec!["lease", "run", "build", "--reason", reason, "--at", "leases@hub", "--"];
        args.extend_from_slice(cmd);
        m.command("fleetlayer")
            .args(&args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap()
    };

    // A `per:` kind's lock, held for one command: its payload names the thing (`lease run --payload`). One repo's
    // lock is held while the other's is taken and given back; a payload that isn't JSON is refused before anything
    // runs.
    let merge = |payload: &str, cmd: &[&str]| {
        let mut args = vec!["lease", "run", "merge", "--payload", payload, "--at", "leases@hub", "--"];
        args.extend_from_slice(cmd);
        f.hub.command("fleetlayer").args(&args).output().unwrap()
    };
    let o = merge(r#"{"repo":"acme/web"}"#, &["sh", "-c", "echo merged"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "merged");
    let o = merge(r#"{"repo":}"#, &["sh", "-c", "echo ran"]);
    assert!(!o.status.success() && !String::from_utf8_lossy(&o.stdout).contains("ran"));
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("--payload isn't JSON"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let o = merge(r#"{"repo":"Not Valid!"}"#, &["sh", "-c", "echo ran"]);
    assert!(!o.status.success() && !String::from_utf8_lossy(&o.stdout).contains("ran"), "a payload the kind refuses");

    // A holder, and a waiter behind it.
    // The holder's work says its pid, so the test stops exactly that process at the end.
    let work_pid = f.hub.home.join("work.pid");
    let script = format!("echo $$ > {}; exec sleep 300", work_pid.display());
    let holder = run(&f.hub, "holder", &["sh", "-c", &script]);
    wait_until("the holder to hold", 30, || line(&f.hub).is_some_and(|(h, _)| h == ["holder"]));
    let waiter = run(&f.hub, "dies", &["true"]);
    wait_until("the waiter to wait", 30, || line(&f.hub).is_some_and(|(_, w)| w == ["dies"]));

    // Killed outright: its request leaves the line soon (its keeper withdraws it), well before the authority's
    // 60-second grace for a waiter whose connection dropped. Usually a second or two; a loaded
    // build machine has taken over 15 (sc-8908), so the test allows 40, which still proves it didn't wait out the grace.
    let started = Instant::now();
    kill9(&waiter);
    f.children.push(waiter);
    wait_until("the dead waiter to leave the line", 40, || line(&f.hub).is_some_and(|(_, w)| w.is_empty()));
    assert!(started.elapsed() < Duration::from_secs(40));

    // A waiter keeps its place while the authority's node restarts, twice in one wait (two deploys in a row: on
    // 3 Dec 2026 a `lease run` gave up at the second).
    let mut keeps = run(&f.hub, "keeps", &["true"]);
    wait_until("the second waiter to wait", 30, || line(&f.hub).is_some_and(|(_, w)| w == ["keeps"]));
    for round in ["first", "second"] {
        f.hub.service("stop", "node");
        f.hub.service("start", "node");
        f.hub.wait_linked("the node to link again", 60);
        wait_until("the authority to answer again", 60, || line(&f.hub).is_some());
        wait_until(&format!("the waiter back in line after the {round} restart"), 60, || {
            line(&f.hub).is_some_and(|(_, w)| w == ["keeps"])
        });
        assert!(keeps.try_wait().unwrap().is_none(), "still waiting after the {round} restart, not given up");
    }

    // The holder killed outright: its keeper releases the lease, and the waiter gets it and runs.
    kill9(&holder);
    f.children.push(holder);
    let until = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(s) = keeps.try_wait().unwrap() {
            break Some(s);
        }
        if Instant::now() > until {
            break None;
        }
        std::thread::sleep(Duration::from_millis(300));
    };
    let status = status.unwrap_or_else(|| {
        let _ = keeps.kill();
        panic!("the waiter didn't get the lease: {:?}", line(&f.hub))
    });
    assert!(status.success(), "{status:?}");
    if let Ok(pid) = std::fs::read_to_string(&work_pid) {
        let _ = Command::new("kill").arg(pid.trim()).status();
    }
}

/// The node's open files, by what they are (socket, pipe, anon_inode, a file).
fn node_fds(m: &Machine) -> std::collections::BTreeMap<String, usize> {
    let mut out = std::collections::BTreeMap::new();
    for e in std::fs::read_dir("/proc").unwrap().flatten() {
        let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else { continue };
        let Ok(cmd) = std::fs::read(format!("/proc/{pid}/cmdline")) else { continue };
        let Ok(env) = std::fs::read(format!("/proc/{pid}/environ")) else { continue };
        let first = cmd.split(|b| *b == 0).next().unwrap_or_default();
        if !String::from_utf8_lossy(first).ends_with("fleetlayer-node") {
            continue;
        }
        let want = format!("FLEETLAYER_INSTANCE={}", m.instance);
        if !env.split(|b| *b == 0).any(|v| v == want.as_bytes()) {
            continue;
        }
        for fd in std::fs::read_dir(format!("/proc/{pid}/fd")).unwrap().flatten() {
            let target = std::fs::read_link(fd.path()).map(|t| t.to_string_lossy().into_owned()).unwrap_or_default();
            let kind = target.split(':').next().unwrap_or("?").to_string();
            let kind = if kind.starts_with('/') { "file".into() } else { kind };
            *out.entry(kind).or_insert(0) += 1;
        }
    }
    out
}

/// A node's open files stay level however many calls go through it: shared tool calls (leases), CLI requests on its
/// socket and a held lease.
#[test]
fn the_node_keeps_no_files_open_after_its_calls() {
    let root = tempfile::Builder::new().prefix("flfds").tempdir().unwrap();
    let f = Fleet { hub: Machine::new(root.path(), "hub"), children: vec![], _root: root };
    let port = free_port();
    f.hub.control(port);
    let o = f.hub.control_cli(&["node", "add", "hub", "--no-owner"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let token = String::from_utf8(o.stdout).unwrap().trim().to_string();
    f.hub.node("hub", port, &token, NODE);
    f.hub.write(".config/fleetlayer/leases.yaml", "kinds:\n  build:\n    slots: 1\n    ttl: 1h\n");
    f.hub.write("policy.yaml", "version: 2\ndefault: allow\nask: []\n");
    let o = f.hub.control_cli(&["acl", "apply", f.hub.home.join("policy.yaml").to_str().unwrap()]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    f.hub.service("start", "control");
    f.hub.service("start", "node");
    f.hub.wait_linked("the node to link", 30);
    wait_until("the authority to answer", 60, || line(&f.hub).is_some());
    let total = |m: &std::collections::BTreeMap<String, usize>| m.values().sum::<usize>();
    // Warm up: whatever is opened once (pools, the first tool process) is open before counting.
    for _ in 0..5 {
        line(&f.hub);
        let o = f.hub.fleetlayer(&["lease", "run", "build", "--at", "leases@hub", "--", "true"]);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }
    std::thread::sleep(Duration::from_secs(2));
    let mut failed = vec![];
    let rounds: [(&str, &dyn Fn()); 3] = [
        ("lease list", &|| {
            line(&f.hub);
        }),
        ("lease run", &|| {
            let o = f.hub.fleetlayer(&["lease", "run", "build", "--at", "leases@hub", "--", "true"]);
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        }),
        ("status and sessions", &|| {
            let _ = f.hub.fleetlayer(&["--json", "status"]);
            let _ = f.hub.fleetlayer(&["sessions", "--json"]);
        }),
    ];
    for (what, call) in rounds {
        let before = node_fds(&f.hub);
        for _ in 0..30 {
            call();
        }
        std::thread::sleep(Duration::from_secs(3));
        let after = node_fds(&f.hub);
        eprintln!("{what}: node fds before {before:?}, after 30 calls {after:?}");
        if total(&after) > total(&before) + 5 {
            failed.push(format!("{what}: before {before:?}, after {after:?}"));
        }
    }
    assert!(failed.is_empty(), "the node keeps files open: {failed:?}");
}

/// A fleet with one node running the leases authority, its `build` kind one slot.
fn one_slot_fleet(prefix: &str) -> Fleet {
    let root = tempfile::Builder::new().prefix(prefix).tempdir().unwrap();
    let f = Fleet { hub: Machine::new(root.path(), "hub"), children: vec![], _root: root };
    let port = free_port();
    f.hub.control(port);
    let o = f.hub.control_cli(&["node", "add", "hub", "--no-owner"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let token = String::from_utf8(o.stdout).unwrap().trim().to_string();
    f.hub.node("hub", port, &token, NODE);
    f.hub.write(".config/fleetlayer/leases.yaml", "kinds:\n  build:\n    slots: 1\n    ttl: 1h\n");
    f.hub.write("policy.yaml", "version: 2\ndefault: allow\nask: []\n");
    let o = f.hub.control_cli(&["acl", "apply", f.hub.home.join("policy.yaml").to_str().unwrap()]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    f.hub.service("start", "control");
    f.hub.service("start", "node");
    f.hub.wait_linked("the node to link", 30);
    wait_until("the authority to answer", 60, || line(&f.hub).is_some());
    f
}

/// Send `sig` to `c` and give its exit code, or fail if it's still running after `secs`.
fn stop_with(c: &mut std::process::Child, sig: &str, secs: u64) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt;
    let _ = Command::new("kill").args([&format!("-{sig}"), &c.id().to_string()]).status();
    let until = Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(s) = c.try_wait().unwrap() {
            // Killed by the signal itself (no handler) reads as the shell's 128 + n too, but the point is a handler
            // that withdraws: the caller checks the line as well.
            return s.code().or_else(|| s.signal().map(|n| 128 + n));
        }
        if Instant::now() > until {
            let _ = c.kill();
            panic!("still running {secs}s after SIG{sig}");
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// A supervisor stops a waiting `lease run` with SIGTERM or SIGHUP, as Ctrl-C does: the request leaves the line at
/// once and the run exits 143 or 129. And while it's still looking for the authority (its node down), it stops too.
/// (cigen-agents, 5 Dec 2026: a TERM left the run waiting and its request in line.)
#[test]
fn a_waiting_run_stopped_with_term_or_hup_withdraws_and_exits() {
    let mut f = one_slot_fleet("flterm");
    let run = |reason: &str, at: bool| {
        let mut args = vec!["lease", "run", "build", "--reason", reason];
        if at {
            args.extend(["--at", "leases@hub"]);
        }
        args.extend(["--", "true"]);
        f.hub
            .command("fleetlayer")
            .args(&args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap()
    };
    let work_pid = f.hub.home.join("work.pid");
    let script = format!("echo $$ > {}; exec sleep 300", work_pid.display());
    let holder = f
        .hub
        .command("fleetlayer")
        .args(["lease", "run", "build", "--reason", "holder", "--at", "leases@hub", "--", "sh", "-c", &script])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    f.children.push(holder);
    wait_until("the holder to hold", 30, || line(&f.hub).is_some_and(|(h, _)| h == ["holder"]));

    for (sig, code) in [("TERM", 143), ("HUP", 129)] {
        let reason = format!("waits-{sig}");
        let mut waiter = run(&reason, true);
        wait_until(&format!("the {sig} waiter to wait"), 30, || {
            line(&f.hub).is_some_and(|(_, w)| w == [reason.clone()])
        });
        // Withdrawn by the run itself, not by its keeper noticing a dead process: the run's exit code says it
        // heard the signal, and the line is empty when it has exited.
        assert_eq!(stop_with(&mut waiter, sig, 10), Some(code), "SIG{sig} while in line");
        assert_eq!(line(&f.hub).map(|(_, w)| w), Some(vec![]), "SIG{sig}: the request left the line");
    }

    // Still looking for the authority (no --at, and the node is down): a TERM stops it too.
    f.hub.service("stop", "node");
    let mut looking = run("looking", false);
    std::thread::sleep(Duration::from_secs(3));
    assert!(looking.try_wait().unwrap().is_none(), "still looking for the authority");
    assert_eq!(stop_with(&mut looking, "TERM", 10), Some(143), "SIGTERM while looking for the authority");
    f.hub.service("start", "node");
    f.hub.wait_linked("the node to link again", 60);
    if let Ok(pid) = std::fs::read_to_string(&work_pid) {
        let _ = Command::new("kill").arg(pid.trim()).status();
    }
}

/// The script a waiting `lease run` is for ($FLEETLAYER_LEASE_PID, as on-dev sets it) is killed outright, leaving the
/// run behind: the run leaves the line and exits, rather than waiting on and later running a build nobody wants.
/// (hosted sync, 5 Dec 2026: on-dev killed by `timeout` or a task stop left its requests in line.)
#[test]
fn a_waiting_run_leaves_the_line_when_its_script_is_killed() {
    let mut f = one_slot_fleet("flscript");
    let work_pid = f.hub.home.join("work.pid");
    let script = format!("echo $$ > {}; exec sleep 300", work_pid.display());
    let holder = f
        .hub
        .command("fleetlayer")
        .args(["lease", "run", "build", "--reason", "holder", "--at", "leases@hub", "--", "sh", "-c", &script])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    f.children.push(holder);
    wait_until("the holder to hold", 30, || line(&f.hub).is_some_and(|(h, _)| h == ["holder"]));

    // The script: anything with a PID that the test can kill.
    let script = Command::new("sleep").arg("300").spawn().unwrap();
    let mut waiter = f
        .hub
        .command("fleetlayer")
        .env("FLEETLAYER_LEASE_PID", script.id().to_string())
        .args(["lease", "run", "build", "--reason", "orphan", "--at", "leases@hub", "--", "true"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    wait_until("the waiter to wait", 30, || line(&f.hub).is_some_and(|(_, w)| w == ["orphan"]));
    kill9(&script);
    let mut script = script;
    let _ = script.wait();
    let until = Instant::now() + Duration::from_secs(15);
    let status = loop {
        if let Some(s) = waiter.try_wait().unwrap() {
            break s;
        }
        if Instant::now() > until {
            let _ = waiter.kill();
            panic!("the run still waits 15s after its script was killed");
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    assert_eq!(status.code(), Some(1), "the run exits 1 when its script has gone");
    assert_eq!(line(&f.hub).map(|(_, w)| w), Some(vec![]), "the request left the line");
    if let Ok(pid) = std::fs::read_to_string(&work_pid) {
        let _ = Command::new("kill").arg(pid.trim()).status();
    }
}

/// A control-plane restart doesn't fail callers (sc-9875): a subscribe and a lease call started while the control
/// plane is down (a deploy's restart) wait for it and succeed once it's back, instead of failing at once.
#[test]
fn a_subscribe_and_a_lease_call_ride_through_a_control_plane_restart() {
    let f = one_slot_fleet("flride");
    f.hub.service("stop", "control");
    wait_until("the node to see the control plane gone", 30, || !f.hub.linked());
    let spawn = |args: &[&str]| {
        f.hub
            .command("fleetlayer")
            .args(args)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    };
    let subscribe = spawn(&["subscribe", "ci", "--subject", "o/api", "--target", "review@hub"]);
    let list = spawn(&["--json", "lease", "list", "--at", "leases@hub"]);
    // Down for a few seconds, as during a deploy, with both calls waiting.
    std::thread::sleep(Duration::from_secs(4));
    f.hub.service("start", "control");
    for (what, child) in [("subscribe", subscribe), ("lease list", list)] {
        let o = child.wait_with_output().unwrap();
        assert!(
            o.status.success(),
            "{what} failed through the restart: {}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
    }
    let subs = f.hub.fleetlayer(&["--json", "subscriptions"]);
    assert!(String::from_utf8_lossy(&subs.stdout).contains("o/api"), "{}", String::from_utf8_lossy(&subs.stdout));
}
