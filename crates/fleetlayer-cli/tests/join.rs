//! Joining with a one-time join token, end to end (sc-8724): a real control plane and a fresh machine's node as
//! background processes. The machine's token file holds only a join token; the node trades it for its own token at its
//! first contact (pinning its key), links, and keeps a token rotated over the link. A join token works once, and a
//! refusal never names it.
//!
//! The other programs come from the same build: `cargo build --workspace --bins` before the tests (CI does).

#![cfg(unix)]

mod common;
#[path = "common/fleet.rs"]
mod fleet;

use fleet::{Machine, wait_until};
use std::path::{Path, PathBuf};
use std::process::Output;

fn bin_dir() -> PathBuf {
    common::bin_dir(&["fleetlayer-control", "fleetlayer-node"])
}

fn machine(root: &Path, name: &str) -> Machine {
    Machine::new(root, name, "join-", bin_dir())
}

struct Fleet {
    _root: tempfile::TempDir,
    hub: Machine,
    boxes: Vec<Machine>,
}

impl Drop for Fleet {
    fn drop(&mut self) {
        for m in &self.boxes {
            m.service("stop", "node");
        }
        self.hub.service("stop", "control");
    }
}

fn out(o: &Output) -> (String, String) {
    (String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

fn token_of(m: &Machine) -> String {
    std::fs::read_to_string(m.home.join(".config/fleetlayer/node-token")).unwrap().trim().to_string()
}

#[test]
fn a_fresh_machine_joins_once_and_keeps_a_rotated_token() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::Builder::new().prefix("fljoin").tempdir().unwrap();
    let f = Fleet {
        hub: machine(root.path(), "hub"),
        boxes: vec![machine(root.path(), "build"), machine(root.path(), "copy")],
        _root: root,
    };
    let port = common::free_port();
    f.hub.control(port);
    let o = f.hub.control_cli(&["node", "add", "build", "--no-owner", "--join-token", "--for", "10m"]);
    let (join, err) = out(&o);
    assert!(o.status.success(), "{err}");
    let join = join.trim().to_string();
    assert!(join.starts_with("flj_") && err.contains("join token"), "{join} {err}");
    f.hub.service("start", "control");

    // The machine has only the join token: it joins, writes its own token over it, and links.
    let build = &f.boxes[0];
    build.node("build", port, &join, "");
    build.service("start", "node");
    common::wait_linked_showing(
        "the joined node to link",
        &[(&build.home, &|| build.fleetlayer(&["--json", "status"]))],
        &[&f.hub.home],
    );
    let mine = token_of(build);
    assert!(mine.starts_with("fln_"), "the join token was traded for the node's own");
    let mode = std::fs::metadata(build.home.join(".config/fleetlayer/node-token")).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    // The same join token on another machine: refused, and the refusal doesn't name it.
    let copy = &f.boxes[1];
    copy.node("build", port, &join, "");
    copy.service("start", "node");
    let mut status = String::new();
    wait_until("the second join to be refused", 30, || {
        status = out(&copy.fleetlayer(&["status"])).0;
        status.contains("was refused")
    });
    assert!(!status.contains(&join), "{status}");
    assert!(!copy.linked());
    copy.service("stop", "node");

    // A rotation over the link: the node keeps the new token, and stays linked with it.
    let o = f.hub.control_cli(&["node", "rotate-token", "build"]);
    let (said, err) = out(&o);
    assert!(o.status.success() && said.contains("has its new token"), "{said} {err}");
    let rotated = token_of(build);
    assert!(rotated.starts_with("fln_") && rotated != mine);
    assert!(!said.contains(&rotated) && !err.contains(&rotated), "never printed");
    build.service("stop", "node");
    build.service("start", "node");
    common::wait_linked_showing(
        "the node to link with its rotated token",
        &[(&build.home, &|| build.fleetlayer(&["--json", "status"]))],
        &[&f.hub.home],
    );

    // --print: the old token stops now, and the output says so.
    let o = f.hub.control_cli(&["node", "rotate-token", "build", "--print"]);
    let (printed, err) = out(&o);
    assert!(o.status.success() && printed.trim().starts_with("fln_") && err.contains("cut off"), "{err}");
    let o = f.hub.control_cli(&["node", "list"]);
    assert!(out(&o).0.contains("build"), "{}", out(&o).1);
}
