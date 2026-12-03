//! `fleetlayer session share|shares|unshare` end to end (sc-9038): a real control plane and node, a Claude Code
//! session the node knows, and two people. A shell shares the session with a person and a team, lists the shares,
//! is refused chat shares (only a person makes one), and stops sharing. Run it alone with `scripts/on-dev test -p
//! fleetlayer-cli --test session_shares -- --nocapture` (after `cargo build --workspace --bins`).

#![cfg(unix)]

mod common;

use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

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
        std::thread::sleep(Duration::from_millis(200));
    }
    panic!("timed out waiting for {what}");
}

struct Machine {
    home: PathBuf,
}

impl Machine {
    fn command(&self, program: &str) -> Command {
        let dir = bin_dir();
        let mut c = Command::new(dir.join(program));
        c.env("HOME", &self.home)
            .env("FLEETLAYER_INSTANCE", "shares-laptop")
            .env("FLEETLAYER_MOVE_SERVICES", "process")
            .env("PATH", format!("{}:/usr/bin:/bin", dir.display()))
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_RUNTIME_DIR")
            .env_remove("FLEETLAYER_CONFIG")
            .env_remove("FLEETLAYER_SOCKET")
            .env_remove("FLEETLAYER_WHY")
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
        let out = self
            .command("fleetlayer-control")
            .arg("--config")
            .arg(self.home.join(".config/fleetlayer/control.yaml"))
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        out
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
        serde_json::from_slice::<Value>(&out.stdout).is_ok_and(|s| s["control"]["connected"] == true)
    }

    /// Someone who signs in, through an invite redeemed on the command line.
    fn person(&self, handle: &str) {
        let code = self.control_cli(&["invite", "add", "--handle", handle]);
        let code = String::from_utf8(code.stdout).unwrap().trim().to_string();
        self.control_cli(&["invite", "redeem", &code, "--new", handle]);
    }
}

struct Stop<'a>(&'a Machine);

impl Drop for Stop<'_> {
    fn drop(&mut self) {
        self.0.service("stop", "node");
        self.0.service("stop", "control");
    }
}

fn text(o: &Output) -> (String, String) {
    (String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

#[test]
fn a_session_is_shared_listed_and_unshared() {
    let root = tempfile::Builder::new().prefix("flshare").tempdir().unwrap();
    let m = Machine { home: root.path().join("laptop") };
    std::fs::create_dir_all(&m.home).unwrap();
    let (port, h) = (free_port(), m.home.display().to_string());
    m.write(".local/state/fleetlayer/control/admin-token", &"a".repeat(64));
    m.write(".local/state/fleetlayer/control/audit-key", &"k".repeat(64));
    m.write(
        ".config/fleetlayer/control.yaml",
        &format!(
            "db: {h}/.local/state/fleetlayer/control/control.db\nlisten: 127.0.0.1:{port}\nhooks_listen: 127.0.0.1:{}\nadmin_token_file: {h}/.local/state/fleetlayer/control/admin-token\naudit_key_file: {h}/.local/state/fleetlayer/control/audit-key\n",
            free_port()
        ),
    );
    let out = m.control_cli(&["node", "add", "laptop"]);
    m.write(".config/fleetlayer/node-token", String::from_utf8(out.stdout).unwrap().trim());
    m.write(
        ".config/fleetlayer/node.yaml",
        &format!(
            "name: laptop\nskills: false\ncontrol:\n  url: \"ws://127.0.0.1:{port}/v1/link\"\n  token_file: {h}/.config/fleetlayer/node-token\nplugins:\n  - name: claude-code\n    command: fleetlayer-claude-code\n    config:\n      hooks: false\n"
        ),
    );
    m.person("sam");
    m.person("dana");
    m.control_cli(&["team", "add", "qa"]);
    m.write("policy.yaml", "version: 2\ndefault: allow\nask: []\n");
    m.control_cli(&["acl", "apply", m.home.join("policy.yaml").to_str().unwrap()]);
    m.service("start", "control");
    m.service("start", "node");
    let _stop = Stop(&m);
    wait_until("the node to link", 30, || m.linked());

    // A running Claude Code session the node knows, as Claude Code registers it, for a live process (this test's).
    let session = "11111111-2222-4333-8444-666666666666";
    let pid = std::process::id();
    let reg = json!({"pid": pid, "sessionId": session, "cwd": h, "name": "review", "peerProtocol": 1,
        "messagingSocketPath": format!("{h}/review.sock")});
    m.write(&format!(".claude/sessions/{pid}.json"), &reg.to_string());
    // The name it goes by (its tab when it has one), once the control plane has it.
    let mut name = String::new();
    wait_until("the control plane to know the session", 30, || {
        let f: Value = serde_json::from_slice(&m.fleetlayer(&["fleet", "--raw"]).stdout).unwrap_or_default();
        let found = f["sessions"].as_array().into_iter().flatten().find(|s| s["sessionId"] == session).cloned();
        match found {
            Some(s) => {
                name = s["meta"]["tab"].as_str().filter(|t| !t.is_empty()).unwrap_or(session).to_string();
                true
            }
            None => false,
        }
    });

    // To a person, to read.
    let out = m.fleetlayer(&["session", "share", &name, "--with", "dana", "--why", "pairing on the review"]);
    let (stdout, stderr) = text(&out);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("is shared with dana (person:dana) to read"), "{stdout}");

    // Chat with agents: refused, saying chat shares are for people only.
    let out = m.fleetlayer(&["session", "share", &name, "--with", "dana", "--chat", "--agents", "--why", "x"]);
    assert!(!out.status.success());
    assert!(text(&out).1.contains("chat shares are for people only"), "{}", text(&out).1);

    // Chat from a shell (an agent's credential): refused, only a person makes a chat share.
    let out = m.fleetlayer(&["session", "share", &name, "--with", "dana", "--chat", "--why", "x"]);
    assert!(!out.status.success());
    assert!(text(&out).1.contains("a chat share lets them approve prompts in this session"), "{}", text(&out).1);

    // To a team, for a week.
    let out = m.fleetlayer(&["session", "share", &name, "--with", "team:qa", "--for", "7d", "--why", "x"]);
    let (stdout, stderr) = text(&out);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("team:qa to read until"), "{stdout}");

    // Listed: by the session, and every shared session on this node.
    let (listed, _) = text(&m.fleetlayer(&["session", "shares", &name]));
    assert!(listed.contains("person:dana") && listed.contains("team:qa"), "{listed}");
    let (all, _) = text(&m.fleetlayer(&["session", "shares"]));
    assert_eq!(all, listed);
    let v: Value = serde_json::from_slice(&m.fleetlayer(&["--json", "session", "shares", &name]).stdout).unwrap();
    let shares = v["shares"].as_array().unwrap();
    assert_eq!(shares.len(), 2, "{v}");
    assert!(shares.iter().all(|s| s["to"] == format!("session:{session}@laptop")), "kept by its ID: {v}");

    // Unshared from the person: only the team's is left, here and for the admin.
    let out = m.fleetlayer(&["session", "unshare", &name, "--with", "dana"]);
    assert!(out.status.success(), "{}", text(&out).1);
    assert!(text(&out).0.contains("is no longer shared with dana"));
    let (listed, _) = text(&m.fleetlayer(&["session", "shares", &name]));
    assert!(!listed.contains("person:dana") && listed.contains("team:qa"), "{listed}");
    let (admin, _) = text(&m.control_cli(&["shares", "list"]));
    assert!(admin.contains("team:qa") && !admin.contains("person:dana"), "{admin}");
    let out = m.fleetlayer(&["session", "unshare", &name, "--with", "dana"]);
    assert!(!out.status.success(), "nothing left to stop");
}
