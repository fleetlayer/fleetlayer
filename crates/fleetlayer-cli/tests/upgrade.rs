//! A fleet on the last release, upgraded to this build (sc-12304): a control plane with device chains and
//! chain-signed approvals, its plane signer, device A (a node sharing a command), device B (the command line that
//! approves) and node C, all on the last release's binaries in the folder FLEETLAYER_COMPAT_OLD. The person sets up
//! the fleet key, signs a policy, starts their chain with both devices, and a run is approved from it. Then the plane,
//! its signer and node A are stopped and started again on this build's binaries, keeping everything they keep, while
//! device B and node C stay on the last release, as a person upgrading one machine at a time would have them.
//!
//! What must hold after: everything set up before is there (the chain, the policy); device A's key log monitor, its
//! state kept from the last release's monitor, checks the upgraded log clean, and so does a first check of it (A's state
//! cleared: only a fleet-key admin's device can check); a log with nothing logged late writes no transition, at the upgrade or at any start after it; device
//! A signs a new policy version; and one-time approvals still work through the upgraded node and the old one, decided
//! from the old device B, while C's command that needs no approval runs as before. Every behaviour is pinned: a change
//! in what an old node or device gets fails the test.
//!
//! Run it with the last release unpacked (the Compat workflow does, with its tarball checked against its SHA256SUMS
//! and its build attestation: `scripts/compat-old`):
//! `FLEETLAYER_COMPAT_OLD=<folder> cargo test -p fleetlayer-cli --test upgrade -- --ignored --nocapture`, after
//! `cargo build --workspace --bins`. Nothing here sleeps for timing or retries: every wait is for something it can see.

#![cfg(unix)]

#[path = "common/chains.rs"]
mod chains;
mod common;
#[path = "common/fleet.rs"]
mod fleet;

use std::path::PathBuf;

use chains::{Fleet, PASS, key_log_size, new_request, ok, status_of, text};
use fleet::{Machine, wait_until};

fn new_bins() -> PathBuf {
    common::bin_dir(&["fleetlayer-control", "fleetlayer-node", "fleetlayer-plane-signer"])
}

/// The last release's binaries: every one this test runs from it, or it stops saying which is missing.
fn old_bins() -> PathBuf {
    let dir = PathBuf::from(
        std::env::var("FLEETLAYER_COMPAT_OLD")
            .expect("FLEETLAYER_COMPAT_OLD names the folder of the last release's binaries (scripts/compat-old)"),
    );
    for b in ["fleetlayer", "fleetlayer-control", "fleetlayer-node", "fleetlayer-plane-signer"] {
        assert!(dir.join(b).is_file(), "{b} isn't in the last release's folder {}", dir.display());
    }
    dir
}

/// Node C, on the last release, sharing `echo` (which the policy asks about) and `plain` (which it doesn't), each
/// leaving its own file when it runs. Stopped when dropped.
struct NodeC(Machine);

impl Drop for NodeC {
    fn drop(&mut self) {
        self.0.service("stop", "node");
    }
}

/// The policy device A signs: ask before every run of an `echo`, anywhere; anything else is allowed.
const POLICY: &str =
    "version: 2\ndefault: allow\nask:\n  - { who: \"*\", can: run, to: \"command:echo@*\", for: once }\n";

#[test]
#[ignore = "needs the last release's binaries in FLEETLAYER_COMPAT_OLD (the Compat workflow, scripts/compat-old)"]
fn a_fleet_on_the_last_release_upgrades_to_this_build() {
    let (old, new) = (old_bins(), new_bins());
    let version = |dir: &PathBuf| {
        let out = std::process::Command::new(dir.join("fleetlayer")).arg("--version").output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    println!("upgrading from {} to {}", version(&old), version(&new));
    let mut f = Fleet::up(false, "upgrade-", old.clone());
    let port = f.port;
    let c = NodeC(Machine::new(f.root.path(), "c", "upgrade-", old.clone()));
    let c_token = ok("node add", f.plane.control_cli(&["node", "add", "c"])).trim().to_string();
    let (c_echo, c_plain) = (c.0.home.join("ran-echo"), c.0.home.join("ran-plain"));
    c.0.node(
        "c",
        port,
        &c_token,
        &format!(
            "plugins: []\ncommands:\n  - name: echo\n    run: [/bin/sh, -c, 'printf ran >> {}']\n    who: [\"*@a\"]\n  \
             - name: plain\n    run: [/bin/sh, -c, 'printf ran >> {}']\n    who: [\"*@a\"]\n",
            c_echo.display(),
            c_plain.display()
        ),
    );
    c.0.service("start", "node");
    c.0.wait_linked("node C to link");

    // On the last release: the fleet key, the monitor's first check, the policy, the chain with both devices, and one
    // approved run.
    f.root_init();
    f.a.write("signed.yaml", POLICY);
    f.chain_start();
    let check = f.check(&f.a);
    assert!(check.status.success(), "the last release's monitor: {}", text(&check));
    let (signed, shown) = f.sign(&[]);
    assert!(signed, "the last release's sign-policy:\n{shown}");
    f.add_device_b();
    let mut known: Vec<String> = vec![];
    let mut first = f.run("a", "echo");
    let r = new_request(&f.plane, "command:echo@a", &known, &mut first);
    known.push(r.id.clone());
    let (approved, shown) = f.approve(&r.id, PASS);
    assert!(approved, "the last release's approve:\n{shown}");
    let out = first.wait_with_output().unwrap();
    assert!(out.status.success(), "the approved run: {}", text(&out));
    // The monitor checks again, so it has kept every leaf the last release logged.
    let check = f.check(&f.a);
    assert!(check.status.success(), "the last release's monitor, after the chain: {}", text(&check));
    let before = key_log_size(port);

    // The upgrade: the plane, its signer and node A, one after another on the same state. B and C stay as they were.
    f.stop();
    for m in [&mut f.plane, &mut f.signer, &mut f.a] {
        m.bins = new.clone();
    }
    f.start();
    c.0.wait_linked("node C to link again, to the upgraded plane");

    // Nothing was logged late, so the upgraded plane writes no transition: the log is as it was.
    assert_eq!(key_log_size(port), before, "the upgrade added leaves to a log with nothing logged late");
    let chain = ok("chain show", f.with(&f.a, &["plane", "chain", "show", "--url", &f.url]));
    assert_eq!(chain.matches(" cli ").count(), 2, "both devices on Ana's chain after the upgrade:\n{chain}");

    // Device A's monitor goes on from the state the last release's kept. Then, its state cleared, it checks as a
    // device that never checked this log would (only a fleet-key admin's device can): clean too.
    let check = f.check(&f.a);
    let checked = text(&check);
    assert!(check.status.success(), "the monitor after the upgrade, from its kept state: {checked}");
    assert!(!checked.contains("finding"), "{checked}");
    std::fs::remove_dir_all(f.a.home.join(".local/state/fleetlayer/key-log-monitor")).unwrap();
    let check = f.check(&f.a);
    let checked = text(&check);
    assert!(check.status.success(), "a first check of the upgraded log: {checked}");
    assert!(checked.contains("first check of this log") && checked.contains("without witnesses"), "{checked}");
    assert!(!checked.contains("transition"), "{checked}");

    // Device A signs the policy's next version on this build.
    f.a.write("signed.yaml", &format!("{POLICY}# the next version\n"));
    let (signed, shown) = f.sign(&[]);
    assert!(signed && shown.contains("is its newest"), "sign-policy after the upgrade:\n{shown}");

    // One-time approvals, decided from the old device B: through the upgraded node A, and through the old node C. Each
    // runs once; the next run asks again.
    for (node, ran) in [("a", f.ran_echo.clone()), ("c", c_echo.clone())] {
        let target = format!("command:echo@{node}");
        let had = std::fs::read_to_string(&ran).unwrap_or_default();
        let mut run = f.run(node, "echo");
        let r = new_request(&f.plane, &target, &known, &mut run);
        known.push(r.id.clone());
        assert_eq!(r.status, "pending", "{target}");
        let (approved, shown) = f.approve(&r.id, PASS);
        assert!(
            approved && shown.contains(&format!("Approved {}", r.id)),
            "the old device's approve of {target}:\n{shown}"
        );
        let out = run.wait_with_output().unwrap();
        assert!(out.status.success(), "the approved run of {target}: {}", text(&out));
        assert_eq!(std::fs::read_to_string(&ran).unwrap(), format!("{had}ran"), "{target}");
        let mut again = f.run(node, "echo");
        let r = new_request(&f.plane, &target, &known, &mut again);
        known.push(r.id.clone());
        assert_eq!(r.status, "pending", "a spent approval for {target} was used again");
        let _ = again.kill();
        let _ = again.wait();
        wait_until("the given-up run's request withdrawn", 30, || status_of(&f.plane, &r.id) == "withdrawn");
        assert_eq!(std::fs::read_to_string(&ran).unwrap(), format!("{had}ran"), "{target}");
    }
    // C's command that needs no approval runs as before.
    let out = f.run("c", "plain").wait_with_output().unwrap();
    assert!(out.status.success(), "the old node's command that needs no approval: {}", text(&out));
    assert_eq!(std::fs::read_to_string(&c_plain).unwrap(), "ran");

    // A start after the upgrade writes no transition either.
    let size = key_log_size(port);
    f.stop();
    f.start();
    c.0.wait_linked("node C to link again, after the restart");
    assert_eq!(key_log_size(port), size, "a later start added leaves");
    let check = f.check(&f.a);
    assert!(check.status.success(), "the monitor after a later start: {}", text(&check));
}
