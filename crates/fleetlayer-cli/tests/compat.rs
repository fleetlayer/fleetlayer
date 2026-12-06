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
    /// Linked, with the link contract the fleet listing says was agreed (a control plane from before contracts doesn't
    /// say).
    Linked(Option<serde_json::Value>),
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
                let v = node.fleet()["nodes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find_map(|n| n["link"].get("version").map(|_| n["link"].clone()));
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

/// The names in a list of capabilities, given as names or as `{name, ...}`.
fn names(list: &serde_json::Value) -> std::collections::BTreeSet<String> {
    let name = |c: &serde_json::Value| c.as_str().or_else(|| c["name"].as_str()).map(String::from);
    list.as_array().into_iter().flatten().filter_map(name).collect()
}

/// The link version and capabilities this build and the old one should agree: the highest both speak, and the
/// capabilities both have at it. An old build from before contracts (no `fleetlayer contracts`) agrees link 1 and none.
fn expected(old: &Path) -> (u64, std::collections::BTreeSet<String>) {
    let ours = fleetlayer_protocol::contract::get("link");
    let out = std::process::Command::new(old.join("fleetlayer")).args(["contracts", "--json"]).output();
    let theirs: Option<serde_json::Value> = out.ok().filter(|o| o.status.success()).and_then(|o| {
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).ok()?;
        v["contracts"].as_array()?.iter().find(|c| c["name"] == "link").cloned()
    });
    let Some(theirs) = theirs else { return (1, Default::default()) };
    let version = theirs["versions"][1].as_u64().unwrap_or(1).min(u64::from(ours.version));
    let at = |c: &serde_json::Value| {
        c["since"].as_u64().is_some_and(|s| s <= version) && c["removed"].as_u64().is_none_or(|r| version < r)
    };
    let theirs: std::collections::BTreeSet<String> = theirs["capabilities"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| at(c))
        .filter_map(|c| c["name"].as_str().map(String::from))
        .collect();
    let ours: std::collections::BTreeSet<String> = ours
        .capabilities
        .iter()
        .filter(|c| u64::from(c.since) <= version && c.removed.is_none_or(|r| version < u64::from(r)))
        .map(|c| c.name.to_string())
        .collect();
    (version, ours.intersection(&theirs).cloned().collect())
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
            Outcome::Linked(agreed) => match agreed {
                Some(link) => {
                    let (version, caps) = (link["version"].as_u64(), names(&link["capabilities"]));
                    let (want_version, want_caps) = expected(&old);
                    if version == Some(want_version) && caps == want_caps {
                        println!("{what}: linked (link {want_version}, {want_caps:?})");
                    } else {
                        println!(
                            "{what}: linked at {version:?} {caps:?}, where both speak link {want_version} {want_caps:?}"
                        );
                        failed.push(what);
                    }
                }
                None => println!("{what}: linked"),
            },
            Outcome::Refused(why) => println!("{what}: refused cleanly\n{why}"),
            Outcome::Failed(why) => {
                println!("{what}: neither linked nor told why\n{why}");
                failed.push(what);
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("; "));
}
