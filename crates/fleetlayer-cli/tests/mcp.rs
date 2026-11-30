//! `fleetlayer mcp serve` against a real control plane and node: the node's own MCP server answers as the CLI does,
//! refusals come back as tool errors, and the tools listed are the ones in `mcp-tools.json`. Run it alone with
//! `scripts/on-dev test -p fleetlayer-cli --test mcp -- --nocapture` (after `cargo build --workspace --bins`).

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

fn bin_dir() -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_BIN_EXE_fleetlayer")).parent().unwrap().to_path_buf();
    for b in ["fleetlayer-control", "fleetlayer-node"] {
        assert!(
            dir.join(b).is_file(),
            "{b} isn't built next to fleetlayer: run `cargo build --workspace --bins` first"
        );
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
}

impl Client {
    fn start(m: &Machine) -> Client {
        let mut child = m
            .command("fleetlayer")
            .args(["mcp", "serve"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for l in BufReader::new(out).lines().map_while(Result::ok) {
                let _ = tx.send(l);
            }
        });
        Client { child, lines, next: 1 }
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
            let line = self.lines.recv_timeout(Duration::from_secs(30)).expect("an answer within 30s");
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
            "name: laptop\nskills: false\nplugins: []\ncontrol:\n  url: \"ws://127.0.0.1:{port}/v1/link\"\n  token_file: {h}/.config/fleetlayer/node-token\n"
        ),
    );
    m.service("start", "control");
    m.service("start", "node");
    let _stop = Stop(&m);
    wait_until("the node to link", 30, || m.linked());

    let mut c = Client::start(&m);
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
}
