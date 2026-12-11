//! fleetlayer-orca against a real Orca: Orca's headless server (`orca serve`, the release's Linux server tarball) in a
//! throwaway HOME, a git repository it knows, agents that are a stand-in `claude` reporting through the Claude Code
//! hook Orca installs and registering the way Claude Code does, and the plugin driven over JSON-RPC on stdio as the
//! node drives it. The plugin's unit tests use a fake Orca socket; this checks the shapes of the real answers (a fake
//! once had them wrong).
//!
//! Ignored by default: it downloads Orca (about 70 MB) the first time. CI's check job runs it
//! (`cargo test -p fleetlayer-orca --test orca_serve -- --ignored`). ORCA_SERVER names an `orca-ide` launcher to use;
//! otherwise `scripts/fetch-orca-server` fetches the pinned release. Linux only.

#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use fleetlayer_plugin::testing::{Driver, code, deliver, meta, sid};
use serde_json::{Value, json};

/// A stand-in for Claude Code: it registers in Claude Code's session registry, reports its turns through Orca's own
/// Claude Code hook (as Claude Code runs it: the event as JSON on stdin), sets Claude Code's title, and writes each
/// prompt it takes to HEARD.
const FAKE: &str = r#"#!/bin/bash
# Run as `claude`: Orca holds a send while it finds a shell in the terminal's foreground, and `/bin/bash` is one.
if [ -z "${FAKE_AS_CLAUDE:-}" ]; then
  export FAKE_AS_CLAUDE=1
  exec -a claude /bin/bash "$0" "$@"
fi
SID=${FAKE_SESSION_ID:-person-0000-0000-0000-000000000001}
hook() {
  printf '{"hook_event_name":"%s","session_id":"%s","cwd":"%s"%s}' "$1" "$SID" "$PWD" "$2" |
    /bin/sh "$HOME/.orca/agent-hooks/claude-hook.sh" > /dev/null 2>&1
}
mkdir -p "$HOME/.claude/sessions"
printf '{"pid":%s,"sessionId":"%s"}' $$ "$SID" > "$HOME/.claude/sessions/$$.json"
# A new process says so: Orca lists the agent from then on, before its first prompt.
hook SessionStart ',"source":"startup"'
# Claude Code's title at rest, which Orca reads as ready for input (`terminal.wait` for tui-idle), and its input box's
# prompt (a pointer and a no-break space).
idle() { printf '\033]0;\342\234\263 Claude Code\007\342\235\257\302\240'; }
# Its input box turns on palette reports and bracketed pastes when it's up, as Claude Code's does (Orca watches for
# them before a fresh launch's first Enter).
printf '\033[?2031h\033[?2004h'
idle
while IFS= read -r line; do
  hook UserPromptSubmit
  printf '%s: %s\n' "$SID" "$line" >> HEARD
  printf 'heard: %s\n' "$line"
  hook Stop
  idle
done
"#;

struct Sandbox {
    /// A fresh folder only this user can open (0700), removed after the processes in it are stopped.
    _tmp: tempfile::TempDir,
    dir: PathBuf,
    home: PathBuf,
    repo: PathBuf,
    orca: PathBuf,
    server: Child,
}

impl Sandbox {
    fn new() -> Sandbox {
        let orca = match std::env::var_os("ORCA_SERVER") {
            Some(p) => PathBuf::from(p),
            None => {
                let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/fetch-orca-server");
                let out = Command::new(script).stderr(Stdio::inherit()).output().expect("fetch-orca-server runs");
                assert!(out.status.success(), "fetch-orca-server failed");
                PathBuf::from(
                    String::from_utf8(out.stdout).unwrap().lines().last().expect("fetch-orca-server prints a path"),
                )
            }
        };
        // Never a guessable path in the shared temp folder: another user could make it first and swap the scripts.
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        let (home, repo) = (dir.join("home"), dir.join("repo"));
        for d in [dir.join("bin"), home.join(".config"), repo.clone()] {
            std::fs::create_dir_all(d).unwrap();
        }
        let fake = dir.join("bin/claude");
        std::fs::write(&fake, FAKE.replace("HEARD", &dir.join("heard.log").display().to_string())).unwrap();
        std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        // Orca's terminals run the person's shell, which sets PATH from these.
        let path = format!("PATH=\"{}:$PATH\"\nexport PATH\n", dir.join("bin").display());
        for rc in [".profile", ".bashrc"] {
            std::fs::write(home.join(rc), &path).unwrap();
        }
        let git = |args: &[&str]| {
            let ok = Command::new("git").args(args).current_dir(&repo).env("HOME", &home).status().unwrap();
            assert!(ok.success(), "git {args:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["-c", "user.name=test", "-c", "user.email=test@example.com", "commit", "-q", "--allow-empty", "-m", "a"]);

        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port().to_string();
        let mut c = Command::new(&orca);
        c.args(["serve", "--port", &port, "--bind", "127.0.0.1", "--no-pairing"]);
        let log = std::fs::File::create(dir.join("serve.log")).unwrap();
        c.stdout(log.try_clone().unwrap()).stderr(log);
        let mut sb =
            Sandbox { server: Sandbox::env_of(&home, &mut c).spawn().unwrap(), _tmp: tmp, dir, home, repo, orca };
        sb.wait_ready();
        sb.cli(&["repo", "add", "--path", &sb.repo.display().to_string()]);
        sb
    }

    fn env_of<'a>(home: &Path, c: &'a mut Command) -> &'a mut Command {
        c.env("HOME", home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env_remove("ORCA_USER_DATA_PATH")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("ORCA_TERMINAL_HANDLE")
            .env_remove("ORCA_PANE_KEY")
    }

    fn user_data(&self) -> PathBuf {
        self.home.join(".config/orca")
    }

    fn wait_ready(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let log = std::fs::read_to_string(self.dir.join("serve.log")).unwrap_or_default();
            if log.contains("Orca server ready") && self.user_data().join("orca-runtime.json").exists() {
                return;
            }
            if let Ok(Some(status)) = self.server.try_wait() {
                panic!("orca serve stopped ({status}):\n{log}");
            }
            assert!(Instant::now() < deadline, "orca serve wasn't ready within 120 seconds:\n{log}");
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    /// Run Orca's own CLI against this server and return its `result`.
    fn cli(&self, args: &[&str]) -> Value {
        let mut c = Command::new(&self.orca);
        c.args(args).arg("--json");
        let out = Sandbox::env_of(&self.home, &mut c).output().unwrap();
        let v: Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|_| panic!("orca {args:?}: {}", String::from_utf8_lossy(&out.stderr)));
        assert_eq!(v["ok"], true, "orca {args:?}: {v}");
        v["result"].clone()
    }

    fn heard(&self) -> String {
        std::fs::read_to_string(self.dir.join("heard.log")).unwrap_or_default()
    }

    fn wait_heard(&self, line: &str) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !self.heard().contains(line) {
            assert!(Instant::now() < deadline, "the agent never took {line:?}; it took {:?}", self.heard());
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn plugin(&self) -> Driver {
        let mut c = Command::new(env!("CARGO_BIN_EXE_fleetlayer-orca"));
        Sandbox::env_of(&self.home, &mut c);
        Driver::start(c)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
        // Orca's terminal daemon, its shells and their agents outlive the server on purpose: stop every process with
        // this HOME.
        let marker = format!("HOME={}\0", self.home.display()).into_bytes();
        for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
            let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else { continue };
            let Ok(env) = std::fs::read(entry.path().join("environ")) else { continue };
            if env.windows(marker.len()).any(|w| w == marker.as_slice()) {
                let _ = Command::new("kill").arg("-KILL").arg(pid.to_string()).status();
            }
        }
        // `_tmp` removes the folder after this.
    }
}

/// The node's `initialize`, with the sandbox's Orca and Claude Code folders.
fn initialize(d: &mut Driver, sb: &Sandbox) -> Value {
    d.call(
        "initialize",
        json!({"protocolVersion": 1, "clientCapabilities": {"_meta": {"fleetlayer.dev/node": {
        "protocol": 1, "node": "test", "machine": "test", "user": "test", "home": sb.home,
        "config": {"user_data": sb.user_data(), "claude_dir": sb.home.join(".claude")}}}}}),
    )
    .unwrap()
}

/// A terminal helper the node would run for `fleetlayer attach`, spoken to over its stdin and stdout.
struct Attached {
    child: Child,
    lines: std::sync::mpsc::Receiver<Value>,
}

impl Attached {
    fn start(sb: &Sandbox, tc: &Value) -> Attached {
        let mut c = Command::new(tc["command"].as_str().unwrap());
        c.args(tc["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap()));
        Sandbox::env_of(&sb.home, &mut c).stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = c.spawn().unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            use std::io::BufRead;
            for l in std::io::BufReader::new(out).lines().map_while(Result::ok) {
                let _ = tx.send(serde_json::from_str(&l).unwrap_or_default());
            }
        });
        Attached { child, lines }
    }

    fn send(&mut self, v: Value) {
        use std::io::Write;
        writeln!(self.child.stdin.as_mut().unwrap(), "{v}").unwrap();
    }

    /// The next line of type `kind`, skipping frames, within 20 seconds.
    fn next(&mut self, kind: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let v = self.lines.recv_timeout(left).unwrap_or_else(|_| panic!("no {kind} within 20 seconds"));
            if v["type"] == kind {
                return v;
            }
            assert_ne!(v["type"], "terminal.closed", "closed while waiting for {kind}: {v}");
        }
    }

    /// Wait for a frame showing `text`.
    fn screen_with(&mut self, text: &str) {
        use base64::Engine;
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut last = String::new();
        while Instant::now() < deadline {
            let Ok(v) = self.lines.recv_timeout(Duration::from_secs(1)) else { continue };
            if v["type"] != "terminal.frame" {
                continue;
            }
            let bytes = base64::engine::general_purpose::STANDARD.decode(v["bytes"].as_str().unwrap()).unwrap();
            last = String::from_utf8_lossy(&bytes).into_owned();
            if last.contains(text) {
                return;
            }
        }
        panic!("no frame showed {text:?} within 20 seconds; the last was {last:?}");
    }
}

impl Drop for Attached {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The listed session at `address`, waiting up to 30 seconds for Orca to see its agent.
fn at(d: &mut Driver, address: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(s) = d.list().into_iter().find(|s| meta(s)["address"] == address) {
            return s;
        }
        assert!(Instant::now() < deadline, "no session at {address} within 30 seconds: {:?}", d.list());
        std::thread::sleep(Duration::from_millis(300));
    }
}

#[test]
#[ignore = "downloads Orca's server; CI runs it with --ignored"]
fn the_plugin_lists_reaches_opens_and_closes_agents_in_a_real_orca() {
    let sb = Sandbox::new();
    let mut d = sb.plugin();
    let init = initialize(&mut d, &sb);
    let role = &init["agentCapabilities"]["_meta"]["fleetlayer.dev/plugin"]["roles"]["session_manager"];
    assert_eq!((role["open"].as_bool(), role["deliver"].as_bool()), (Some(true), Some(true)));
    assert!(d.list().is_empty(), "no agents yet");

    // An agent the person started in Orca: listed with Claude Code's own session ID, found by the pane it runs in.
    let made =
        sb.cli(&["terminal", "create", "--worktree", &format!("path:{}", sb.repo.display()), "--command", "claude"]);
    let handle = made["terminal"]["handle"].as_str().expect("Orca names the terminal").to_string();
    let planning = at(&mut d, &handle);
    sb.cli(&["terminal", "wait", "--terminal", &handle, "--for", "tui-idle", "--timeout-ms", "30000"]);
    let m = meta(&planning);
    assert_eq!(m["harness"], "claude", "{planning}");
    assert_eq!(sid(&planning), "person-0000-0000-0000-000000000001", "{planning}");
    assert_eq!(planning["cwd"].as_str().map(Path::new), Some(sb.repo.as_path()));

    // A message is typed in and taken as one prompt.
    assert_eq!(deliver(&mut d, &planning, "hello there").unwrap()["via"], "typed");
    sb.wait_heard("person-0000-0000-0000-000000000001: hello there");

    // Attaching (`fleetlayer attach`): the helper the plugin names shows the screen and types keys and pastes in.
    let tc = d
        .call(
            "_fleetlayer.dev/terminal/command",
            json!({"sessionId": sid(&planning), "mode": "input", "cols": 100, "rows": 30}),
        )
        .unwrap();
    let mut t = Attached::start(&sb, &tc);
    assert_eq!(t.next("terminal.opened")["mode"], "input");
    t.screen_with("heard: hello there");
    t.send(json!({"type": "terminal.keys", "keys": ["o", "k", "enter"], "id": "k1"}));
    assert_eq!(t.next("terminal.typed")["id"], "k1");
    sb.wait_heard("person-0000-0000-0000-000000000001: ok");
    t.screen_with("heard: ok");
    t.send(json!({"type": "terminal.paste", "text": "pasted", "id": "p1"}));
    assert_eq!(t.next("terminal.typed")["id"], "p1");
    t.send(json!({"type": "terminal.keys", "keys": ["enter"], "id": "k2"}));
    assert_eq!(t.next("terminal.typed")["id"], "k2");
    sb.wait_heard("pasted");
    t.send(json!({"type": "terminal.scrollback", "lines": 50, "id": "s1"}));
    assert!(t.next("terminal.scrollback")["text"].as_str().unwrap().contains("heard: hello there"));
    t.send(json!({"type": "terminal.release"}));
    assert_eq!(t.next("terminal.closed")["code"], "detached");

    // An address that isn't an agent's is never typed into.
    let bogus = json!({"sessionId": "nobody", "_meta": {"fleetlayer.dev/session": {"address": "term_nobody"}}});
    let e = deliver(&mut d, &bogus, "hello").unwrap_err();
    assert_eq!(code(&e), -32010, "{e}");

    // Opening: a terminal in the worktree that holds the folder, with the node's environment, ready before the
    // answer, and the first prompt taken.
    let opened = d
        .call(
            "_fleetlayer.dev/session/open",
            json!({"label": "worker", "cwd": sb.repo, "harness": "claude", "args": [],
                   "env": {"FAKE_SESSION_ID": "worker-0000-0000-0000-000000000002"}, "prompt": "first task"}),
        )
        .unwrap();
    assert!(opened["promptError"].is_null(), "{opened}");
    assert_eq!(opened["sessionId"], "worker-0000-0000-0000-000000000002", "{opened}");
    sb.wait_heard("worker-0000-0000-0000-000000000002: first task");
    let worker = opened["address"].as_str().unwrap().to_string();
    at(&mut d, &worker);

    // Closing it closes its terminal, and it's gone from the list.
    d.call("session/close", json!({"sessionId": "worker-0000-0000-0000-000000000002"})).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while d.list().iter().any(|s| meta(s)["address"] == worker.as_str()) {
        assert!(Instant::now() < deadline, "the worker was still listed 20 seconds after closing");
        std::thread::sleep(Duration::from_millis(300));
    }
    // The person's agent is still there.
    at(&mut d, &handle);

    // A plugin that starts while Orca already runs an agent tells the node to read its list once it has looked: the
    // node's own first read may have come before Orca answered, and nothing else would make it read again
    // (sc-12206: a chat was missing from the fleet for hours after a plugin restart).
    let mut again = sb.plugin();
    initialize(&mut again, &sb);
    again.wait_note("sessions/changed after the first look", |v| v["method"] == "_fleetlayer.dev/sessions/changed");
}
