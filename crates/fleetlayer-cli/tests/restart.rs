//! `fleetlayer session restart` end to end (sc-10353): a control plane and one node whose private tmux runs a fake
//! `claude`. A Claude Code session the node knows (`starter`) starts `worker` in a tab; restarting `worker` closes it
//! and resumes it by its ID in the same tab and folder, and the session that started it is still its parent and hears
//! nothing about it. A rolling restart's `--dry-run` lists it and restarts nothing.
//!
//! Skipped when tmux isn't installed, unless FLEETLAYER_REQUIRE_TMUX is set (CI sets it). Run it alone with
//! `scripts/on-dev test -p fleetlayer-cli --test restart -- --nocapture`.

#![cfg(unix)]

mod common;
#[path = "common/fleet.rs"]
mod fleet;

use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use fleet::{Machine, Stop, free_port, text, wait_until};
use serde_json::Value;

fn bin_dir() -> PathBuf {
    common::bin_dir(&["fleetlayer-control", "fleetlayer-node", "fleetlayer-claude-code", "fleetlayer-tmux"])
}

/// A stand-in for Claude Code in tmux: it registers itself the way Claude Code does (resumed, under the ID it was
/// given), and echoes what it's sent.
const FAKE: &str = r#"#!/bin/sh
ID="fake-$$"
NAME=""
while [ $# -gt 0 ]; do
  case $1 in
    --name) NAME=$2; shift ;;
    --resume|-r) ID=$2; shift ;;
  esac
  shift
done
printf '{"pid":%s,"sessionId":"%s","status":"idle","name":"%s","nameSource":"user","cwd":"%s"}' $$ "$ID" "$NAME" "$PWD" > "SESSIONS/$$.tmp"
mv "SESSIONS/$$.tmp" "SESSIONS/$$.json"
printf 'ready> '
while IFS= read -r line; do
  echo "heard: $line"
  printf 'ready> '
done
"#;

struct Tmux {
    program: String,
    socket: String,
    env_home: PathBuf,
}

impl Drop for Tmux {
    fn drop(&mut self) {
        let _ = Command::new(&self.program)
            .args(["-L", &self.socket, "kill-server"])
            .env("TMUX_TMPDIR", self.env_home.join("tmp"))
            .output();
    }
}

/// The running session in `tab` as the node lists it.
fn in_tab(m: &Machine, tab: &str) -> Option<Value> {
    let v: Value = serde_json::from_slice(&m.fleetlayer(&["--json", "sessions"]).stdout).unwrap_or_default();
    v.as_array().into_iter().flatten().find(|s| s["tab"] == tab && s["running"] == true).cloned()
}

/// `id`'s parent as the control plane records it.
fn parent_of(m: &Machine, id: &str) -> Value {
    let f = m.fleet();
    f["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|s| s["sessionId"] == id)
        .map(|s| s["parent"].clone())
        .unwrap_or_default()
}

#[test]
fn a_restarted_session_comes_back_in_its_tab_with_its_parent() {
    // By its full path: the node's PATH is only this machine's own folders and the system's.
    let tmux_program = std::env::var("FLEETLAYER_TMUX").unwrap_or_else(|_| {
        let found = Command::new("sh").args(["-c", "command -v tmux"]).output().ok();
        found
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|p| !p.is_empty())
            .unwrap_or("tmux".into())
    });
    if !Command::new(&tmux_program).arg("-V").output().is_ok_and(|o| o.status.success()) {
        assert!(std::env::var_os("FLEETLAYER_REQUIRE_TMUX").is_none(), "tmux isn't installed, and CI needs it");
        eprintln!("tmux isn't installed: skipped");
        return;
    }
    let root = tempfile::Builder::new().prefix("flrestart").tempdir().unwrap();
    let m = Machine::new(root.path(), "alpha", "restart-", bin_dir());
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
    m.write("policy.yaml", "version: 2\ndefault: allow\nask: []\n");
    m.control_cli(&["acl", "apply", m.home.join("policy.yaml").to_str().unwrap()]);
    let token = String::from_utf8(m.control_cli(&["node", "add", "alpha"]).stdout).unwrap();
    m.write(".config/fleetlayer/node-token", token.trim());
    let socket = format!("fl-restart-{}", std::process::id());
    m.write(
        ".config/fleetlayer/node.yaml",
        &format!(
            "name: alpha\nskills: false\ncontrol:\n  url: \"ws://127.0.0.1:{port}/v1/link\"\n  token_file: {h}/.config/fleetlayer/node-token\nplugins:\n  - name: claude-code\n    command: fleetlayer-claude-code\n    config:\n      hooks: false\n  - name: tmux\n    command: fleetlayer-tmux\n    config:\n      program: {tmux_program}\n      socket: {socket}\n      shell: /bin/sh\n"
        ),
    );
    std::fs::create_dir_all(m.home.join("tmp")).unwrap();
    std::fs::create_dir_all(m.home.join(".claude/sessions")).unwrap();
    let sessions = m.home.join(".claude/sessions").display().to_string();
    m.write("bin/claude", &FAKE.replace("SESSIONS", &sessions));
    std::fs::set_permissions(m.home.join("bin/claude"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    m.write(".profile", &format!("PATH=\"{}:$PATH\"\nexport PATH\n", m.home.join("bin").display()));
    let _tmux = Tmux { program: tmux_program, socket, env_home: m.home.clone() };
    // A second node with no sessions of its own, restarting alpha's through the control plane.
    let b = Machine::new(root.path(), "beta", "restart-", bin_dir());
    let token = String::from_utf8(m.control_cli(&["node", "add", "beta"]).stdout).unwrap();
    b.write(".config/fleetlayer/node-token", token.trim());
    let bh = b.home.display().to_string();
    b.write(
        ".config/fleetlayer/node.yaml",
        &format!(
            "name: beta\nskills: false\ncontrol:\n  url: \"ws://127.0.0.1:{port}/v1/link\"\n  token_file: {bh}/.config/fleetlayer/node-token\n"
        ),
    );

    m.service("start", "control");
    let mut stop = Stop(vec![(&m, "control")]);
    m.service("start", "node");
    stop.0.insert(0, (&m, "node"));
    b.service("start", "node");
    stop.0.insert(0, (&b, "node"));
    common::wait_linked(
        "both nodes to link",
        &[(&m.home, &|| m.fleetlayer(&["--json", "status"])), (&b.home, &|| b.fleetlayer(&["--json", "status"]))],
    );

    let starter = "11111111-2222-4333-8444-0000000000aa";
    let folder = m.home.join("work-restart");
    std::fs::create_dir_all(&folder).unwrap();
    let rx = m.claude_session(starter, "starter", &folder);
    wait_until("the control plane to list the starter", 60, || {
        m.fleet()["sessions"].as_array().into_iter().flatten().any(|s| s["sessionId"] == starter)
    });
    let out =
        m.as_session(starter, &["--json", "session", "start", "--tab", "worker", "--cwd", folder.to_str().unwrap()]);
    assert!(out.status.success(), "{}", text(&out));
    let started: Value = serde_json::from_slice(&out.stdout).unwrap();
    let id = started["sessionId"].as_str().expect("the started session's ID").to_string();
    wait_until("the worker's parent to be recorded", 60, || !parent_of(&m, &id).is_null());
    let parent = parent_of(&m, &id);
    let before = in_tab(&m, "worker").expect("the worker runs");

    // Listed by a rolling restart's dry run, and nothing restarted.
    let out = m.fleetlayer(&["session", "restart", "--tab", "work*", "--dry-run"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("worker@alpha\tready"), "{}", text(&out));

    // Restarted: the same session back in its tab and folder, its parent the same, and the parent told nothing.
    let out = m.fleetlayer(&["--json", "session", "restart", "worker", "--wait", "--reason", "a new MCP server"]);
    assert!(out.status.success(), "{}", text(&out));
    let outcome: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(outcome["result"], "restarted", "{outcome}");
    assert_eq!(outcome["told"], false, "idle with nothing running: told nothing");
    wait_until("the worker to run again", 60, || in_tab(&m, "worker").is_some_and(|s| s["sessionId"] == id.as_str()));
    let after = in_tab(&m, "worker").unwrap();
    assert_eq!(after["cwd"], before["cwd"]);
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(parent_of(&m, &id), parent, "the session that started it is still its parent");
    while let Ok(line) = rx.recv_timeout(Duration::from_secs(5)) {
        let v: Value = serde_json::from_str(&line).unwrap_or_default();
        assert_ne!(v["type"], "user", "the parent heard about the restart: {line}");
    }

    // From the other node, through the control plane: listed with --fleet, then restarted by a pattern of nodes, two at
    // a time.
    let out = b.fleetlayer(&["session", "restart", "--fleet", "--tab", "work*", "--dry-run"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("worker@alpha\tready"), "{}", text(&out));
    let out = b.fleetlayer(&[
        "--json",
        "session",
        "restart",
        "--on",
        "a*",
        "--tab",
        "worker",
        "--parallel",
        "2",
        "--reason",
        "an upgrade",
    ]);
    assert!(out.status.success(), "{}", text(&out));
    let rolled: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(rolled["restarts"][0]["result"], "restarted", "{rolled}");
    wait_until("the worker to run again", 60, || in_tab(&m, "worker").is_some_and(|s| s["sessionId"] == id.as_str()));
    assert_eq!(parent_of(&m, &id), parent, "the session that started it is still its parent");
}
