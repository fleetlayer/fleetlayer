//! `fleetlayer mcp serve` against a real control plane and node: the node's own MCP server answers as the CLI does,
//! refusals come back as tool errors, and the tools listed are the ones in `mcp-tools.json`. Run it alone with
//! `scripts/on-dev test -p fleetlayer-cli --test mcp -- --nocapture` (after `cargo build --workspace --bins`).

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// The newest change under `dir`.
fn newest(dir: &std::path::Path) -> std::time::SystemTime {
    let mut t = std::time::UNIX_EPOCH;
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        let m = if p.is_dir() { newest(&p) } else { e.metadata().and_then(|m| m.modified()).unwrap_or(t) };
        t = t.max(m);
    }
    t
}

fn bin_dir() -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_BIN_EXE_fleetlayer")).parent().unwrap().to_path_buf();
    let crates = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    for b in ["fleetlayer-control", "fleetlayer-node"] {
        assert!(
            dir.join(b).is_file(),
            "{b} isn't built next to fleetlayer: run `cargo build --workspace --bins` first"
        );
        // `cargo test` rebuilds only the binary under test (fleetlayer), never these: an old one fails strangely (an
        // old node doesn't know the MCP server's first line).
        let built = std::fs::metadata(dir.join(b)).and_then(|m| m.modified()).unwrap();
        let sources = newest(&crates.join(b).join("src")).max(newest(&crates.join("fleetlayer-protocol/src")));
        assert!(built >= sources, "{b} is older than its sources: run `cargo build --workspace --bins` first");
    }
    dir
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
            .env("FLEETLAYER_INSTANCE", "mcp-laptop")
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

    fn write(&self, rel: &str, text: &str) {
        use std::os::unix::fs::PermissionsExt;
        let p = self.home.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    fn service(&self, verb: &str, component: &str) {
        let out = self.fleetlayer(&["move-receive", "service", verb, component]);
        if verb == "start" {
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        }
    }

    fn linked(&self) -> bool {
        let out = self.fleetlayer(&["--json", "status"]);
        serde_json::from_slice::<Value>(&out.stdout).is_ok_and(|s| s["control"]["connected"] == true)
    }
}

struct Stop<'a>(&'a Machine);

impl Drop for Stop<'_> {
    fn drop(&mut self) {
        self.0.service("stop", "node");
        self.0.service("stop", "control");
    }
}

/// `fleetlayer mcp serve` as a client sees it: one request at a time, each answered in order.
struct Client {
    child: std::process::Child,
    lines: std::sync::mpsc::Receiver<String>,
    next: u64,
    said: std::sync::Arc<std::sync::Mutex<String>>,
}

impl Client {
    fn start(m: &Machine, env: &[(&str, &str)]) -> Client {
        let mut child = m
            .command("fleetlayer")
            .args(["mcp", "serve"])
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for l in BufReader::new(out).lines().map_while(Result::ok) {
                let _ = tx.send(l);
            }
        });
        // What the relay says on stderr, for the failure message when it exits.
        let said = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let err = child.stderr.take().unwrap();
        let keep = said.clone();
        std::thread::spawn(move || {
            for l in BufReader::new(err).lines().map_while(Result::ok) {
                eprintln!("relay: {l}");
                keep.lock().unwrap().push_str(&format!("{l}\n"));
            }
        });
        Client { child, lines, next: 1, said }
    }

    fn notify(&mut self, method: &str) {
        let m = json!({"jsonrpc": "2.0", "method": method});
        writeln!(self.child.stdin.as_mut().unwrap(), "{m}").unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        let m = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(self.child.stdin.as_mut().unwrap(), "{m}").unwrap();
        loop {
            let line = match self.lines.recv_timeout(Duration::from_secs(30)) {
                Ok(l) => l,
                Err(e) => panic!(
                    "no answer to {method} ({}); the relay said: {:?}",
                    match e {
                        std::sync::mpsc::RecvTimeoutError::Disconnected => "the relay exited",
                        std::sync::mpsc::RecvTimeoutError::Timeout => "nothing within 30s",
                    },
                    self.said.lock().unwrap()
                ),
            };
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["id"] == id {
                return v;
            }
        }
    }

    fn call(&mut self, tool: &str, args: Value) -> Value {
        let v = self.request("tools/call", json!({"name": tool, "arguments": args}));
        assert!(v.get("error").is_none(), "{tool}: {v}");
        v["result"].clone()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn text(r: &Value) -> &str {
    r["content"][0]["text"].as_str().unwrap_or_default()
}

#[test]
fn the_nodes_own_tools_answer_as_the_cli_does() {
    let root = tempfile::Builder::new().prefix("flmcp").tempdir().unwrap();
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
    let out = m
        .command("fleetlayer-control")
        .arg("--config")
        .arg(m.home.join(".config/fleetlayer/control.yaml"))
        .args(["node", "add", "laptop"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    m.write(".config/fleetlayer/node-token", String::from_utf8(out.stdout).unwrap().trim());
    m.write(
        ".config/fleetlayer/node.yaml",
        &format!(
            "name: laptop\nskills: false\ncontrol:\n  url: \"ws://127.0.0.1:{port}/v1/link\"\n  token_file: {h}/.config/fleetlayer/node-token\nplugins:\n  - name: claude-code\n    command: fleetlayer-claude-code\n    config:\n      hooks: false\n"
        ),
    );
    m.service("start", "control");
    m.service("start", "node");
    let _stop = Stop(&m);
    wait_until("the node to link", 30, || m.linked());

    // A running Claude Code session the node knows: its registry file, as Claude Code writes it, for a live process
    // (this test's).
    let session = "11111111-2222-4333-8444-555555555555";
    let pid = std::process::id();
    let reg = json!({"pid": pid, "sessionId": session, "cwd": h, "name": "review", "peerProtocol": 1,
        "messagingSocketPath": format!("{h}/review.sock")});
    m.write(&format!(".claude/sessions/{pid}.json"), &reg.to_string());
    let mut c = Client::start(&m, &[]);
    let init = c.request(
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}),
    );
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18", "{init}");
    assert_eq!(init["result"]["serverInfo"]["name"], "fleetlayer");
    assert!(init["result"]["instructions"].as_str().unwrap().contains("msg_send"));
    c.notify("notifications/initialized");

    // The tools listed are the generated definitions.
    let listed = c.request("tools/list", json!({}));
    let names: Vec<&str> =
        listed["result"]["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    let file: Value = serde_json::from_str(include_str!("../../fleetlayer-protocol/mcp-tools.json")).unwrap();
    let expected: Vec<&str> = file.as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    assert_eq!(names, expected);

    // `me`, from a shell: the same answer as the CLI's.
    let me = c.call("me", json!({}));
    assert_ne!(me["isError"], true, "{me}");
    let cli: Value = serde_json::from_slice(&m.fleetlayer(&["--json", "me"]).stdout).unwrap_or_default();
    assert_eq!(me["structuredContent"]["caller"], "-", "{me}");
    assert_eq!(me["structuredContent"]["address"], cli["address"], "{me} vs {cli}");

    // Sessions and the fleet: the node's JSON.
    let s = c.call("sessions", json!({}));
    assert_eq!(s["structuredContent"]["node"], "laptop", "{s}");
    let f = c.call("fleet", json!({}));
    assert!(f["structuredContent"]["nodes"].as_array().is_some_and(|n| !n.is_empty()), "{f}");

    // A refusal is a tool error with the node's own words, as the CLI prints them.
    let r = c.call("msg_send", json!({"to": "nobody@laptop", "text": "hello"}));
    assert_eq!(r["isError"], true, "{r}");
    let cli = m.fleetlayer(&["msg", "send", "--to", "nobody@laptop", "hello"]);
    let cli_err = String::from_utf8_lossy(&cli.stderr);
    assert!(cli_err.contains(text(&r)), "the tool says {:?}, the CLI {cli_err:?}", text(&r));

    // Typed input is checked: a missing argument and an unknown tool are errors, not crashes.
    let r = c.call("msg_send", json!({"to": "nobody@laptop"}));
    assert_eq!(r["isError"], true);
    assert!(text(&r).contains("text is required"), "{r}");
    let r = c.call("no_such_tool", json!({}));
    assert_eq!(r["isError"], true);
    let r = c.call("session_start", json!({"tab": "x", "cwd": "relative/dir"}));
    assert!(text(&r).contains("absolute"), "{r}");

    // A watch from a shell is refused as the CLI's is; one that names a bad status never reaches the node.
    let r = c.call("watch", json!({"session": "x@laptop", "status": ["sleeping"]}));
    assert_eq!(r["isError"], true);
    assert!(text(&r).contains("status sleeping"), "{r}");

    // No leases authority on this fleet: said plainly.
    let r = c.call("lease_list", json!({}));
    assert_eq!(r["isError"], true);
    assert!(text(&r).contains("no leases authority"), "{r}");

    // The session, through its own relay: the node sees that session, as it does for the CLI run in it.
    wait_until("the node to list the session", 30, || {
        let out = m.fleetlayer(&["--json", "sessions", "--all"]);
        String::from_utf8_lossy(&out.stdout).contains(session)
    });
    let env = [("CLAUDE_CODE_SESSION_ID", session)];
    let mut s = Client::start(&m, &env);
    s.request(
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}),
    );
    s.notify("notifications/initialized");
    let me = s.call("me", json!({}));
    let caller = me["structuredContent"]["caller"].as_str().unwrap_or("-").to_string();
    assert!(caller == "review" || caller == session, "the session, not a shell: {me}");
    let cli = m.command("fleetlayer").args(["--json", "me"]).envs(env).output().unwrap();
    let cli: Value = serde_json::from_slice(&cli.stdout).unwrap_or_default();
    assert_eq!(me["structuredContent"]["address"], cli["address"], "the CLI in the same session: {cli}");
    assert_eq!(me["structuredContent"]["address"], format!("{caller}@laptop"));
    // A watch is a session's: refused from a shell, set for the session, as with the CLI.
    let shell = c.call("watch", json!({"channel": "ci", "duration": "30m"}));
    assert_eq!(shell["isError"], true, "a shell has no session to tell: {shell}");
    let w = s.call("watch", json!({"channel": "ci", "duration": "30m", "note": "test"}));
    assert_ne!(w["isError"], true, "{w}");
    assert!(w["structuredContent"]["id"].as_str().is_some_and(|id| id.starts_with('w')), "{w}");
    let watches = String::from_utf8_lossy(&m.fleetlayer(&["--json", "watches"]).stdout).into_owned();
    assert!(watches.contains(&caller) || watches.contains(session), "the watch is the session's: {watches}");
}
