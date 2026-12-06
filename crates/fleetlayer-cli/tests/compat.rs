//! Old and new binaries together (docs/compatibility.md): a control plane from one build and a node from the other,
//! both ways round, where the other build is the last release's binaries in the folder FLEETLAYER_COMPAT_OLD. Each pair
//! passes if the node links, or if it's refused cleanly (the refusal names the side to upgrade); a node that neither
//! links nor is told why fails it. The Compat workflow runs it against the last release, for information: during alpha
//! a pair may be refused by design.
//!
//! Run it yourself with the last release unpacked somewhere:
//! `FLEETLAYER_COMPAT_OLD=<folder> cargo test -p fleetlayer-cli --test compat -- --ignored --nocapture`.

#![cfg(unix)]

mod common;
#[path = "common/fleet.rs"]
mod fleet;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fleet::{Machine, Stop, free_port, text};

fn new_bins() -> PathBuf {
    common::bin_dir(&["fleetlayer-control", "fleetlayer-node"])
}

/// How one pair went.
enum Outcome {
    /// Linked, at the link version the fleet listing says was agreed (a control plane from before contracts doesn't say).
    Linked(Option<u64>),
    Refused(String),
    Failed(String),
}

/// A control plane from `control_bins` and a node from `node_bins`, under `root`: whether the node links.
fn pair(root: &Path, label: &str, control_bins: PathBuf, node_bins: PathBuf) -> Outcome {
    let prefix = format!("compat-{label}-");
    let plane = Machine::new(root, "plane", &prefix, control_bins);
    let node = Machine::new(root, "node", &prefix, node_bins);
    let (port, ph) = (free_port(), plane.home.display().to_string());
    plane.write(".local/state/fleetlayer/control/admin-token", &"a".repeat(64));
    plane.write(".local/state/fleetlayer/control/audit-key", &"k".repeat(64));
    plane.write(
        ".config/fleetlayer/control.yaml",
        &format!(
            "db: {ph}/.local/state/fleetlayer/control/control.db\nlisten: 127.0.0.1:{port}\nhooks_listen: 127.0.0.1:{}\nadmin_token_file: {ph}/.local/state/fleetlayer/control/admin-token\naudit_key_file: {ph}/.local/state/fleetlayer/control/audit-key\n",
            free_port()
        ),
    );
    let token = String::from_utf8(plane.control_cli(&["node", "add", "node"]).stdout).unwrap();
    let nh = node.home.display().to_string();
    node.write(".config/fleetlayer/node-token", token.trim());
    node.write(
        ".config/fleetlayer/node.yaml",
        &format!(
            "name: node\nskills: false\ncontrol:\n  url: \"ws://127.0.0.1:{port}/v1/link\"\n  token_file: {nh}/.config/fleetlayer/node-token\nplugins: []\n"
        ),
    );
    plane.service("start", "control");
    let mut stop = Stop(vec![(&plane, "control")]);
    node.service("start", "node");
    stop.0.insert(0, (&node, "node"));
    let until = Instant::now() + Duration::from_secs(60);
    while Instant::now() < until {
        if node.linked() {
            // The version the control plane says it agreed with the node, when it says (planes from sc-10181 on).
            let agreed = (0..20).find_map(|_| {
                let v =
                    node.fleet()["nodes"].as_array().into_iter().flatten().find_map(|n| n["link"]["version"].as_u64());
                if v.is_none() {
                    std::thread::sleep(Duration::from_millis(250));
                }
                v
            });
            return Outcome::Linked(agreed);
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    let status = text(&node.fleetlayer(&["status"]));
    if status.contains("Upgrade") { Outcome::Refused(status) } else { Outcome::Failed(status) }
}

#[test]
#[ignore = "run by the Compat workflow, with the last release's binaries in FLEETLAYER_COMPAT_OLD"]
fn this_build_and_the_last_release_link_or_refuse_cleanly() {
    let old = PathBuf::from(
        std::env::var("FLEETLAYER_COMPAT_OLD").expect("FLEETLAYER_COMPAT_OLD: the last release's binaries"),
    );
    let root = tempfile::Builder::new().prefix("flcompat").tempdir().unwrap();
    let mut failed = vec![];
    for (label, control, node) in [("new-plane", new_bins(), old.clone()), ("old-plane", old.clone(), new_bins())] {
        let what = format!("{} control plane, {} node", &label[..3], if label == "new-plane" { "old" } else { "new" });
        match pair(&root.path().join(label), label, control, node) {
            Outcome::Linked(agreed) => {
                let [low, high] = fleetlayer_protocol::contract::get("link").range();
                match agreed {
                    Some(v) if v < u64::from(low) || v > u64::from(high) => {
                        println!("{what}: linked at link {v}, outside this build's {low}–{high}");
                        failed.push(what);
                    }
                    Some(v) => println!("{what}: linked (link {v})"),
                    None => println!("{what}: linked"),
                }
            }
            Outcome::Refused(why) => println!("{what}: refused cleanly\n{why}"),
            Outcome::Failed(why) => {
                println!("{what}: neither linked nor told why\n{why}");
                failed.push(what);
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("; "));
}
