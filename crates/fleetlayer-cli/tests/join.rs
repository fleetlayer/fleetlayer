//! Joining with a one-time join token, end to end (sc-8724): a real control plane and a fresh machine's node as
//! background processes. The machine's token file holds only a join token; the node trades it for its own token at its
//! first contact (pinning its key), links, and keeps a token rotated over the link. A join token works once, and a
//! refusal never names it.
//!
//! The other programs come from the same build: `cargo build --workspace --bins` before the tests (CI does).

#![cfg(unix)]

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

fn bin_dir() -> PathBuf {
    common::bin_dir(&["fleetlayer-control", "fleetlayer-node"])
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
        Machine { home, instance: format!("join-{name}") }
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
        hub: Machine::new(root.path(), "hub"),
        boxes: vec![Machine::new(root.path(), "build"), Machine::new(root.path(), "copy")],
        _root: root,
    };
    let port = free_port();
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
