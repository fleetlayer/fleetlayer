//! ACP sessions with no terminal, end to end: a real control plane and node as background processes, the acp plugin,
//! and its agent host run by hand (`FLEETLAYER_ACP_HOST=manual`) with a made-up ACP agent
//! (`plugins/acp/e2e/fake-agent.py`, no model behind it). Proves a start opens no tab and takes its first prompt, a
//! message reaches the session, its permission prompt is answered with `fleetlayer session answer`, Stop ends a turn,
//! the transcript reads as any other, a close ends the session and a resume loads it again, and the node restarting
//! cuts no turn.
//!
//! The other programs come from the same build: `cargo build --workspace --bins` before the tests (CI does).

#![cfg(unix)]

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

fn bin_dir() -> PathBuf {
    common::bin_dir(&["fleetlayer-control", "fleetlayer-node", "fleetlayer-acp"])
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
        Machine { home, instance: format!("acp-{name}") }
    }

    fn command(&self, program: &str) -> Command {
        let dir = bin_dir();
        let mut c = Command::new(dir.join(program));
        c.env("HOME", &self.home)
            .env("FLEETLAYER_INSTANCE", &self.instance)
            .env("FLEETLAYER_MOVE_SERVICES", "process")
            // The test runs the agent host itself: no user service is set up.
            .env("FLEETLAYER_ACP_HOST", "manual")
            .env("PATH", format!("{}:/usr/bin:/bin", dir.display()))
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_RUNTIME_DIR")
            .env_remove("FLEETLAYER_CONFIG")
            .env_remove("FLEETLAYER_SOCKET")
            .env_remove("FLEETLAYER_WHY")
            .env_remove("FLEETLAYER_PERSON")
            .env_remove("FLEETLAYER_PRESENCE")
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
    m: Machine,
    host: Option<std::process::Child>,
}

impl Fleet {
    fn logs(&self) -> String {
        let mut o = text(&self.m.fleetlayer(&["status"])).0;
        for e in walk(&self.m.home) {
            if e.extension().is_some_and(|x| x == "log") {
                let t = std::fs::read_to_string(&e).unwrap_or_default();
                let tail: Vec<&str> = t.lines().rev().take(40).collect();
                o.push_str(&format!("== {}\n{}\n", e.display(), tail.into_iter().rev().collect::<Vec<_>>().join("\n")));
            }
        }
        o
    }

    fn start_host(&mut self) {
        let log = std::fs::File::create(self.m.home.join("acp-host.log")).unwrap();
        let child = self.m.command("fleetlayer-acp").arg("serve").stderr(log).spawn().unwrap();
        self.host = Some(child);
    }

    /// The node's own view of the session in tab `api`, when it lists it.
    fn session(&self) -> Option<serde_json::Value> {
        let out = self.m.fleetlayer(&["--json", "sessions", "--raw"]);
        let all: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
        all.as_array()?.iter().find(|s| s["meta"]["tab"] == "api" && s["meta"]["running"] != false).cloned()
    }

    fn transcript(&self) -> String {
        text(&self.m.fleetlayer(&["transcript", "api", "--types", "user,assistant"])).0
    }

    fn wait(&self, what: &str, secs: u64, mut f: impl FnMut(&Fleet) -> bool) {
        let until = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < until {
            if f(self) {
                return;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        let all = text(&self.m.fleetlayer(&["--json", "sessions", "--raw", "--all"])).0;
        panic!("timed out waiting for {what}\nsessions: {all}\ntranscript: {}\n{}", self.transcript(), self.logs());
    }
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else {
            out.push(p);
        }
    }
    out
}

impl Drop for Fleet {
    fn drop(&mut self) {
        if let Some(mut h) = self.host.take() {
            let _ = h.kill();
            let _ = h.wait();
        }
        for c in ["node", "control"] {
            self.m.service("stop", c);
        }
    }
}

fn text(o: &Output) -> (String, String) {
    (String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

#[test]
fn an_acp_agent_runs_as_a_session_with_no_terminal() {
    let root = tempfile::Builder::new().prefix("flacp").tempdir().unwrap();
    let mut f = Fleet { m: Machine::new(root.path(), "box"), _root: root, host: None };
    let port = free_port();
    f.m.control(port);
    let out = f.m.control_cli(&["node", "add", "box"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let token = String::from_utf8(out.stdout).unwrap().trim().to_string();
    let agent = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugins/acp/e2e/fake-agent.py");
    f.m.node(
        "box",
        port,
        &token,
        &format!(
            "plugins:\n  - name: acp\n    command: fleetlayer-acp\n    config:\n      agents:\n        fake-acp: {{ program: python3, args: [\"{}\"] }}\n",
            agent.display()
        ),
    );
    f.m.write("policy.yaml", "version: 2\ndefault: allow\nask: []\n");
    let out = f.m.control_cli(&["acl", "apply", f.m.home.join("policy.yaml").to_str().unwrap()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    f.start_host();
    f.m.service("start", "control");
    f.m.service("start", "node");
    wait_until("the node to link", 30, || f.m.linked());
    let work = f.m.home.join("work");
    std::fs::create_dir_all(&work).unwrap();

    // A start opens no tab: the host makes the session, and the first prompt goes in through it.
    let out = f.m.fleetlayer(&[
        "session",
        "start",
        "--tab",
        "api",
        "--cwd",
        work.to_str().unwrap(),
        "--harness",
        "fake-acp",
        "--prompt",
        "hello",
    ]);
    assert!(out.status.success(), "{:?}\n{}", text(&out), f.logs());
    f.wait("the first turn", 30, |f| f.transcript().contains("pong: hello"));
    let s = f.session().unwrap();
    assert_eq!((s["meta"]["harness"].as_str(), s["harnessPlugin"].as_str()), (Some("fake-acp"), Some("acp")));
    assert!(s["manager"].is_null(), "no session manager: {s}");
    assert_eq!(s["meta"]["capabilities"]["interrupt"], true, "{s}");

    // A message from a shell on the node reaches it through the host.
    let out = f.m.fleetlayer(&["msg", "send", "--to", "api", "ASK before touching"]);
    assert!(out.status.success(), "{:?}", text(&out));
    f.wait("the permission prompt", 30, |f| f.session().is_some_and(|s| s["meta"]["prompt"]["kind"] == "permission"));
    let s = f.session().unwrap();
    let prompt = s["meta"]["prompt"].clone();
    assert_eq!(prompt["tool"]["command"], "touch /tmp/x", "{prompt}");
    assert_eq!(prompt["options"][0]["label"], "Allow", "{prompt}");
    let out = f.m.fleetlayer(&["session", "answer", "api", "--prompt", prompt["id"].as_str().unwrap(), "--pick", "1"]);
    assert!(out.status.success(), "{:?}", text(&out));
    f.wait("the answer to reach the agent", 30, |f| f.transcript().contains("picked yes"));
    f.wait("the prompt to clear", 30, |f| f.session().is_some_and(|s| s["meta"]["prompt"].is_null()));

    // A turn that runs is stopped, and the node restarting meanwhile doesn't cut it.
    let out = f.m.fleetlayer(&["msg", "send", "--to", "api", "SLOW work"]);
    assert!(out.status.success(), "{:?}", text(&out));
    f.wait("the slow turn", 30, |f| f.session().is_some_and(|s| s["meta"]["status"] == "working"));
    f.m.service("stop", "node");
    f.m.service("start", "node");
    wait_until("the node to link again", 30, || f.m.linked());
    f.wait("the turn to still run", 30, |f| f.session().is_some_and(|s| s["meta"]["status"] == "working"));
    let out = f.m.fleetlayer(&["session", "interrupt", "api"]);
    assert!(out.status.success(), "{:?}", text(&out));
    f.wait("the turn to stop", 30, |f| f.session().is_some_and(|s| s["meta"]["status"] == "idle"));

    // Closed, it ends; resumed by its ID, the agent loads it again.
    let id = f.session().unwrap()["sessionId"].as_str().unwrap().to_string();
    let out = f.m.fleetlayer(&["session", "close", "api"]);
    assert!(out.status.success(), "{:?}", text(&out));
    f.wait("the session to end", 30, |f| f.session().is_none());
    let out = f.m.fleetlayer(&["session", "resume", &id, "--prompt", "again"]);
    assert!(out.status.success(), "{:?}\n{}", text(&out), f.logs());
    f.wait("the resumed turn", 30, |f| f.transcript().contains("pong: again"));
    assert_eq!(f.session().unwrap()["sessionId"].as_str(), Some(id.as_str()));
}
