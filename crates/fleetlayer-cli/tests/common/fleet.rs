//! A small fleet for end-to-end tests: machines (each a home folder with its own Fleetlayer instance), the control
//! plane and nodes started as services, and a Claude Code session a node knows whose messages the test reads. Shared by
//! the tests that need one (`#[path = "common/fleet.rs"] mod fleet;`), each of which uses only some of it.

#![allow(dead_code, reason = "each test that includes this uses only some of it")]

use std::io::{BufRead, BufReader};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub fn free_port() -> u16 {
    crate::common::free_port()
}

pub fn wait_until(what: &str, secs: u64, mut f: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < until {
        if f() {
            return;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    panic!("timed out waiting for {what}");
}

pub struct Machine {
    pub home: PathBuf,
    pub instance: String,
    /// Where the binaries are (`common::bin_dir`).
    pub bins: PathBuf,
    /// Variables every program run on this machine gets besides the usual ones ([`Machine::with_env`]).
    pub env: Vec<(String, String)>,
}

impl Machine {
    /// A machine named `name` under `root`, its Fleetlayer instance `<prefix><name>`.
    pub fn new(root: &Path, name: &str, prefix: &str, bins: PathBuf) -> Machine {
        let home = root.join(name);
        std::fs::create_dir_all(&home).unwrap();
        Machine { home, instance: format!("{prefix}{name}"), bins, env: vec![] }
    }

    /// This machine, with `key` set to `value` for every program it runs (`FLEETLAYER_ACP_HOST=manual`, say).
    pub fn with_env(mut self, key: &str, value: &str) -> Machine {
        self.env.push((key.to_string(), value.to_string()));
        self
    }

    pub fn command(&self, program: &str) -> Command {
        let dir = &self.bins;
        let mut c = Command::new(dir.join(program));
        c.env("HOME", &self.home)
            .env("FLEETLAYER_INSTANCE", &self.instance)
            .env("FLEETLAYER_MOVE_SERVICES", "process")
            .env("PATH", format!("{}:{}:/usr/local/bin:/usr/bin:/bin", self.home.join("bin").display(), dir.display()))
            .env("TMUX_TMPDIR", self.home.join("tmp"))
            .env("SHELL", "/bin/sh")
            .env_remove("TMUX")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_RUNTIME_DIR")
            .env_remove("FLEETLAYER_CONFIG")
            .env_remove("FLEETLAYER_SOCKET")
            .env_remove("FLEETLAYER_WHY")
            .env_remove("FLEETLAYER_PERSON")
            .env_remove("FLEETLAYER_PRESENCE")
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .env_remove("CODEX_THREAD_ID")
            .env_remove("FLEETLAYER_SESSION_ID")
            .env_remove("FLEETLAYER_SESSION_ADDRESS")
            .env_remove("HERDR_PANE_ID")
            .current_dir(&self.home);
        c.envs(self.env.iter().map(|(k, v)| (k, v)));
        c
    }

    pub fn fleetlayer(&self, args: &[&str]) -> Output {
        self.command("fleetlayer").args(args).output().unwrap()
    }

    /// As the session `session` on this node (Claude Code's own variable names it).
    pub fn as_session(&self, session: &str, args: &[&str]) -> Output {
        self.command("fleetlayer").env("CLAUDE_CODE_SESSION_ID", session).args(args).output().unwrap()
    }

    /// The control plane's own command line, on its config; it must succeed.
    pub fn control_cli(&self, args: &[&str]) -> Output {
        let config = self.home.join(".config/fleetlayer/control.yaml");
        let out = self.command("fleetlayer-control").arg("--config").arg(config).args(args).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "fleetlayer-control {args:?}: {err}");
        out
    }

    /// A private file under this machine's home.
    pub fn write(&self, rel: &str, text: &str) {
        let p = self.home.join(rel);
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir).unwrap();
        }
        let mut f = std::fs::OpenOptions::new();
        std::os::unix::fs::OpenOptionsExt::mode(f.write(true).create(true).truncate(true), 0o600);
        std::io::Write::write_all(&mut f.open(&p).unwrap(), text.as_bytes()).unwrap();
    }

    /// Start or stop a service; a stop never panics (it runs in `Drop`).
    pub fn service(&self, verb: &str, component: &str) {
        let out = self.command("fleetlayer").args(["move-receive", "service", verb, component]).output();
        if verb == "start" {
            let out = out.unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        }
    }

    /// A control plane's config here, listening on `port` (and a free port for its hooks), with its admin token and
    /// audit key.
    pub fn control(&self, port: u16) {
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

    /// A node's config here, named `name`, linking to the control plane on `port` with `token`; `rest` is the rest of
    /// its node.yaml (plugins, say).
    pub fn node(&self, name: &str, port: u16, token: &str, rest: &str) {
        let h = self.home.display();
        self.write(".config/fleetlayer/node-token", token);
        self.write(
            ".config/fleetlayer/node.yaml",
            &format!(
                "name: {name}\nskills: false\ncontrol:\n  url: \"ws://127.0.0.1:{port}/v1/link\"\n  token_file: {h}/.config/fleetlayer/node-token\n{rest}"
            ),
        );
    }

    /// Wait for this machine's node to link, or fail with why ([`crate::common::wait_linked`]).
    pub fn wait_linked(&self, what: &str) {
        crate::common::wait_linked(what, &[(&self.home, &|| self.fleetlayer(&["--json", "status"]))]);
    }

    pub fn linked(&self) -> bool {
        let out = self.fleetlayer(&["--json", "status"]);
        serde_json::from_slice::<Value>(&out.stdout).is_ok_and(|s| s["control"]["connected"] == true)
    }

    pub fn fleet(&self) -> Value {
        serde_json::from_slice(&self.fleetlayer(&["fleet", "--raw"]).stdout).unwrap_or_default()
    }

    /// A Claude Code session this node knows, registered as Claude Code registers one (for this test's own process),
    /// with a messaging socket this test listens on: what it's sent arrives on the receiver.
    pub fn claude_session(&self, id: &str, title: &str, cwd: &Path) -> Receiver<String> {
        let socket = self.home.join(format!("{title}.sock"));
        let socket_s = socket.display().to_string();
        let pid = std::process::id();
        let reg = json!({"pid": pid, "sessionId": id, "cwd": cwd, "name": title, "peerProtocol": 1,
            "messagingSocketPath": socket_s});
        self.write(&format!(".claude/sessions/{pid}.json"), &reg.to_string());
        let hash = hex(&Sha256::digest(socket_s.as_bytes()));
        self.write(&format!(".claude/sessions/{pid}.{hash}.key"), &json!({"peerToken": "t"}).to_string());
        let listener = UnixListener::bind(&socket).unwrap();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(conn) = conn else { return };
                for line in BufReader::new(conn).lines() {
                    let Ok(line) = line else { break };
                    if tx.send(line).is_err() {
                        return;
                    }
                }
            }
        });
        rx
    }
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub struct Stop<'a>(pub Vec<(&'a Machine, &'static str)>);

impl Drop for Stop<'_> {
    fn drop(&mut self) {
        for (m, c) in &self.0 {
            m.service("stop", c);
        }
    }
}

pub fn text(o: &Output) -> String {
    format!("{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

/// The next frame a session's socket got, as the text of its `user` message.
pub fn next_message(rx: &Receiver<String>) -> String {
    let until = Instant::now() + Duration::from_secs(30);
    while let Some(left) = until.checked_duration_since(Instant::now()) {
        let Ok(line) = rx.recv_timeout(left) else { break };
        let v: Value = serde_json::from_str(&line).unwrap_or_default();
        if v["type"] == "user" {
            return v["message"]["content"].as_str().unwrap_or_default().to_string();
        }
    }
    panic!("no message reached the session");
}
