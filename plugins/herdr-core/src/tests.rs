//! Tests: herdr-core's answers read as sessions, and the plugin against a fake core on a Unix socket that answers
//! with records shaped as herdr-core's OpenRPC schema says.

use std::sync::Mutex as StdMutex;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::sync::mpsc::UnboundedSender;

use super::*;
use crate::hc::{Record, apply, parse_note};
use crate::terminal::{self as helper, Frame};

/// A terminal record as herdr-core's `Terminal` schema has it, running `argv` with `status` (None: never reported).
fn record(address: &str, argv: &[&str], pid: i64, status: Option<&str>) -> Value {
    json!({
        "address": address,
        "name": null,
        "labels": {},
        "argv": argv,
        "cwd": "/home/ada/app",
        "state": "live",
        "created_ms": 1_767_225_600_000u64,
        "screen": "exact",
        "cols": 120,
        "rows": 40,
        "pid": pid,
        "foreground": {"pid": pid, "name": argv[0], "argv": argv, "cwd": "/home/ada/app"},
        "status": status.map(|s| json!({"state": s, "app": "claude", "msg": "", "title": ""})),
        "records": {},
        "reported": status.is_some(),
        "status_ms": status.map(|_| 1_767_225_700_000u64),
        "title": "✳ Fix the login page",
        "turn": 0,
        "keep": false,
        "exit_code": null,
        "signal": null,
        "reason": null,
        "finished_ms": null,
    })
}

// ---------------------------------------------------------------- herdr-core's records as sessions

#[test]
fn an_agent_is_its_foreground_program_or_the_app_it_reports() {
    let t = |argv: &[&str], status: Option<&str>| Terminal::from_value(&record("t1", argv, 10, status)).unwrap();
    assert_eq!(hc::harness(&t(&["claude"], None)).as_deref(), Some("claude"));
    assert_eq!(hc::harness(&t(&["/usr/local/bin/codex", "--full-auto"], None)).as_deref(), Some("codex"));
    assert_eq!(
        hc::harness(&t(&["node", "/usr/lib/node_modules/@openai/codex/bin/codex.js"], None)).as_deref(),
        Some("codex")
    );
    assert_eq!(hc::harness(&t(&["zsh"], None)), None, "a shell isn't a session");
    assert_eq!(hc::harness(&t(&["-zsh"], Some("idle"))), None, "nor is a shell an agent left its last report in");
    assert_eq!(hc::harness(&t(&["cargo", "test"], None)), None);
    // A wrapper that runs Claude Code and says so in its status reports.
    assert_eq!(hc::harness(&t(&["my-wrapper"], Some("idle"))).as_deref(), Some("claude"));
}

#[test]
fn status_comes_from_the_program_status_records() {
    let mut t = Terminal::from_value(&record("t1", &["claude"], 10, None)).unwrap();
    assert_eq!(hc::status(&t), Status::Unknown);
    for (word, want) in [
        ("idle", Status::Idle),
        ("working", Status::Working),
        ("done", Status::Done),
        ("error", Status::Done),
        ("blocked", Status::Blocked),
        ("napping", Status::Unknown),
    ] {
        t.status = Some(Record { state: word.into(), app: "claude".into() });
        assert_eq!(hc::status(&t), want, "{word}");
    }
    t.status = Some(Record { state: "idle".into(), app: String::new() });
    t.records.insert("build".into(), Record { state: "blocked".into(), app: String::new() });
    assert_eq!(hc::status(&t), Status::Blocked, "a blocked record needs a person even when the root is idle");
    t.status = None;
    t.records.insert("build".into(), Record { state: "working".into(), app: String::new() });
    assert_eq!(hc::status(&t), Status::Working);
}

#[test]
fn claude_code_sessions_are_found_by_their_process_and_tabs_by_their_label() {
    let reg = |pid, id: &str| hc::Registration { pid, session_id: id.into(), parked_job_id: None, entrypoint: None };
    let mut v = record("t3", &["claude"], 41, Some("idle"));
    let a = hc::agent(&Terminal::from_value(&v).unwrap(), &[reg(41, "s41"), reg(7, "s7")]).unwrap();
    assert_eq!((a.session_id.as_deref(), a.tab.as_str()), (Some("s41"), "Fix the login page"));
    assert_eq!(a.status_changed_at, Timestamp::from_millisecond(1_767_225_700_000).ok());
    v["labels"] = json!({hc::TAB_LABEL: "login fix"});
    let a = hc::agent(&Terminal::from_value(&v).unwrap(), &[]).unwrap();
    assert_eq!((a.session_id.as_deref(), a.tab.as_str()), (None, "login fix"));
    assert_eq!(session_info(&a, 0).session_id, "@t3");
    v["address"] = json!("box/t3");
    assert!(hc::agent(&Terminal::from_value(&v).unwrap(), &[]).is_none(), "another machine's node lists it");
    v["address"] = json!("t3");
    v["state"] = json!("finished");
    assert!(hc::agent(&Terminal::from_value(&v).unwrap(), &[]).is_none());
}

#[test]
fn events_apply_to_the_snapshot_as_herdr_core_says() {
    let r = record("t1", &["claude"], 10, Some("working"));
    let idle = apply(
        Some(r.clone()),
        "status",
        &json!({"status": {"state": "idle", "app": "claude"}, "records": {}, "reported": true, "status_ms": 5}),
    );
    let t = Terminal::from_value(idle.as_ref().unwrap()).unwrap();
    assert_eq!((hc::status(&t), t.status_ms), (Status::Idle, Some(5)));
    let shell = apply(Some(r.clone()), "foreground", &json!({"pid": 11, "name": "zsh", "argv": ["zsh"], "cwd": "/"}));
    assert_eq!(hc::harness(&Terminal::from_value(&shell.unwrap()).unwrap()), None);
    let done = apply(
        Some(r.clone()),
        "finished",
        &json!({"reason": "exited", "exit_code": 0, "signal": null, "finished_ms": 9}),
    );
    let t = Terminal::from_value(&done.unwrap()).unwrap();
    assert_eq!((t.state.as_str(), t.foreground.is_none()), ("finished", true));
    assert_eq!(apply(Some(r.clone()), "removed", &json!({})), None);
    assert_eq!(apply(None, "created", &r), Some(r.clone()));
    let lost =
        apply(Some(r), "lost", &json!({"reason": "signaled", "exit_code": null, "signal": 9, "finished_ms": null}));
    let t = Terminal::from_value(&lost.unwrap()).unwrap();
    assert_eq!((t.state.as_str(), t.pid, t.foreground.is_none()), ("live", None, true));
}

#[test]
fn notifications_parse() {
    let e = r#"{"jsonrpc":"2.0","method":"event","params":{"seq":42,"type":"status","terminal":"t7","data":{"status":null}}}"#;
    assert_eq!(
        parse_note(e),
        Note::Event { seq: 42, kind: "status".into(), terminal: "t7".into(), data: json!({"status": null}) }
    );
    assert_eq!(
        parse_note(r#"{"jsonrpc":"2.0","method":"heartbeat","params":{"seq":42}}"#),
        Note::Heartbeat { seq: 42 }
    );
    assert_eq!(
        parse_note(r#"{"jsonrpc":"2.0","method":"missed","params":{"seq":57,"terminals":[]}}"#),
        Note::Missed { seq: 57, terminals: vec![] }
    );
    let doc = r#"{"jsonrpc":"2.0","method":"event","params":{"seq":43,"type":"doc","data":{"name":"x","version":2}}}"#;
    assert_eq!(parse_note(doc), Note::Other, "documents name no terminal");
    assert_eq!(parse_note("not json"), Note::Other);
}

#[test]
fn the_socket_is_where_herdr_core_puts_it() {
    let home = Path::new("/home/ada");
    let vars = |pairs: &'static [(&'static str, &'static str)]| {
        move |k: &str| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())
    };
    assert_eq!(hc::socket_path(home, &vars(&[("HC_SOCKET", "/tmp/hc.sock")])), PathBuf::from("/tmp/hc.sock"));
    assert_eq!(
        hc::socket_path(home, &vars(&[("XDG_RUNTIME_DIR", "/run/user/1000"), ("XDG_CONFIG_HOME", "/nowhere")])),
        PathBuf::from("/run/user/1000/herdr-core/default.sock")
    );
    assert_eq!(
        hc::socket_path(
            home,
            &vars(&[("XDG_RUNTIME_DIR", "/run/user/1000"), ("HC_SESSION", "scratch"), ("XDG_CONFIG_HOME", "/nowhere")])
        ),
        PathBuf::from("/run/user/1000/herdr-core/scratch.sock")
    );
    assert_eq!(
        hc::config_socket("shell = [\"nu\"]\nsocket = \"/srv/hc.sock\" # mine\n").as_deref(),
        Some("/srv/hc.sock")
    );
    assert_eq!(hc::config_socket("[machines]\nsocket = \"/x\"\n"), None, "only a top-level setting");
    assert_eq!(hc::config_socket("draft_wait = 60\n"), None);
}

#[test]
fn herdr_core_errors_sort_into_kinds() {
    let e = |kind: &str| json!({"code": -32000, "message": "no terminal t9", "data": {"kind": kind, "hint": "…"}});
    assert!(matches!(hc::classify(&e("not_found")), Failure::NotHere(m) if m == "no terminal t9"));
    assert!(matches!(hc::classify(&e("finished")), Failure::NotHere(_)));
    assert!(matches!(hc::classify(&e("blocked")), Failure::Blocked(_)));
    assert!(matches!(hc::classify(&e("unavailable")), Failure::Other(_)));
    assert_eq!(failure(Failure::Blocked("blocked".into())).code, code::BUSY);
}

#[test]
fn a_new_session_runs_the_agent_labelled_with_its_tab() {
    let open = OpenSession {
        label: "login fix".into(),
        cwd: "/home/ada/app".into(),
        harness: "claude".into(),
        args: vec!["--name".into(), "login fix".into()],
        prompt: None,
        env: [("CLAUDE_CONFIG_DIR".to_string(), "/home/ada/.claude-b".to_string())].into(),
        surface: None,
    };
    let p = run_params(&open);
    assert_eq!(p["argv"], json!(["claude", "--name", "login fix"]));
    assert_eq!(p["labels"][hc::TAB_LABEL], "login fix");
    assert_eq!(p["env"]["CLAUDE_CONFIG_DIR"], "/home/ada/.claude-b");
    assert_eq!((p["cwd"].as_str(), p["no_parent"].as_bool()), (Some("/home/ada/app"), Some(true)));
}

// ---------------------------------------------------------------- the terminal helper

#[test]
fn terminals_stream_through_the_plugins_own_helper() {
    let core = Core { socket: "/run/user/1000/herdr-core/default.sock".into() };
    let c = terminal_command(&core, "t7", ext::TerminalMode::Control, 100, 30);
    assert_eq!(c.args, ["terminal", "control", "t7", "100", "30", "/run/user/1000/herdr-core/default.sock"]);
    let c = terminal_command(&core, "t7", ext::TerminalMode::Observe, 3, 1);
    assert_eq!(&c.args[1..5], ["observe", "t7", "20", "5"], "a usable minimum size");
    let p = helper::parse_args(&c.args[1..]).unwrap();
    assert_eq!((p.mode, p.terminal.as_str(), p.cols, p.rows), (helper::Mode::Observe, "t7", 20, 5));
    assert!(helper::parse_args(&["watch".to_string()]).is_none());
}

#[test]
fn input_attaches_passively_at_the_terminals_own_size() {
    let t = Terminal::from_value(&record("t7", &["claude"], 1, None)).unwrap();
    let args = |mode| helper::Args { mode, terminal: "t7".into(), cols: 80, rows: 24, socket: "/s".into() };
    let p = helper::attach_params(&args(helper::Mode::Input), &t);
    assert_eq!((p["cols"].as_u64(), p["rows"].as_u64(), p["resumed"].as_bool()), (Some(120), Some(40), Some(true)));
    assert_eq!(p["observe"], false);
    let p = helper::attach_params(&args(helper::Mode::Control), &t);
    assert_eq!((p["cols"].as_u64(), p["rows"].as_u64(), p["resumed"].as_bool()), (Some(80), Some(24), Some(false)));
    assert_eq!(helper::attach_params(&args(helper::Mode::Observe), &t)["observe"], true);
}

#[tokio::test]
async fn frames_round_trip() {
    let bytes =
        [helper::encode(0, helper::DATA, b"{}"), helper::encode(7, helper::CREDIT, &5u32.to_le_bytes())].concat();
    assert_eq!(&bytes[..9], [0, 0, 0, 0, 0, 2, 0, 0, 0]);
    let mut r = &bytes[..];
    assert_eq!(
        helper::read_frame(&mut r).await.unwrap(),
        Frame { channel: 0, kind: helper::DATA, payload: b"{}".to_vec() }
    );
    assert_eq!(
        helper::read_frame(&mut r).await.unwrap(),
        Frame { channel: 7, kind: helper::CREDIT, payload: vec![5, 0, 0, 0] }
    );
    assert!(helper::read_frame(&mut r).await.is_err(), "the end of the stream");
}

#[test]
fn scrollback_is_the_last_lines() {
    assert_eq!(helper::scrollback_of("old 1\nold 2\nready>\n\n\n", 2), ("old 2\nready>".into(), true));
    assert_eq!(helper::scrollback_of("old 1\nready>", 50), ("old 1\nready>".into(), false));
    assert_eq!(helper::paste_bytes("a\nb"), b"\x1b[200~a\nb\x1b[201~");
}

// ---------------------------------------------------------------- against a fake core

/// What the fake core holds: its terminals, the calls it had, and its event subscribers.
#[derive(Default)]
struct Fake {
    terminals: Vec<Value>,
    calls: Vec<(String, Value)>,
    subscribers: Vec<UnboundedSender<String>>,
    seq: u64,
}

type FakeCore = Arc<StdMutex<Fake>>;

fn fake_answer(fake: &FakeCore, method: &str, p: &Value) -> Result<Value, Value> {
    let mut f = fake.lock().unwrap();
    f.calls.push((method.to_string(), p.clone()));
    let not_found = || json!({"code": -32000, "message": format!("no terminal {}", p["terminal"]), "data": {"kind": "not_found", "hint": "hc ls"}});
    let find = |f: &Fake| f.terminals.iter().find(|t| t["address"] == p["terminal"]).cloned();
    match method {
        "terminal.list" => Ok(json!({"terminals": f.terminals, "hidden_finished": 0, "machines": []})),
        "events.subscribe" => Ok(json!({"seq": f.seq, "terminals": f.terminals, "channel": null})),
        "terminal.get" | "terminal.kill" => find(&f).ok_or_else(not_found),
        "terminal.send" => match find(&f) {
            Some(t) if t["status"]["state"] == "blocked" => {
                Err(json!({"code": -32000, "message": "t1 is blocked", "data": {"kind": "blocked", "hint": "--force"}}))
            }
            Some(t) => Ok(json!({"turn": 1, "status": t["status"]["state"], "started": true})),
            None => Err(not_found()),
        },
        "terminal.interrupt" => Ok(json!({"outcome": "stopped", "key": "esc"})),
        "terminal.read" => match find(&f) {
            Some(_) => Ok(json!({"text": "earlier output\n\u{276f} \n\n\n"})),
            None => Err(not_found()),
        },
        // Framed connections only; the channel a viewer's frames go on.
        "terminal.attach" => match find(&f) {
            Some(t) => Ok(json!({"channel": 5, "terminal": t})),
            None => Err(not_found()),
        },
        "terminal.run" => {
            let mut t = record("t9", &["claude"], 99, Some("idle"));
            t["labels"] = p["labels"].clone();
            t["cwd"] = p["cwd"].clone();
            f.terminals.push(t.clone());
            Ok(t)
        }
        _ => Err(json!({"code": -32601, "message": "method not found"})),
    }
}

/// A fake herdr-core listening at `socket`, holding `terminals`.
fn fake_core(socket: &Path, terminals: Vec<Value>) -> FakeCore {
    let fake: FakeCore = Arc::new(StdMutex::new(Fake { terminals, ..Default::default() }));
    let listener = UnixListener::bind(socket).unwrap();
    let f = fake.clone();
    tokio::spawn(async move {
        while let Ok((conn, _)) = listener.accept().await {
            let f = f.clone();
            tokio::spawn(async move {
                let (r, mut w) = conn.into_split();
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
                let (raw_tx, mut raw_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
                tokio::spawn(async move {
                    loop {
                        let bytes = tokio::select! {
                            Some(line) = rx.recv() => format!("{line}\n").into_bytes(),
                            Some(raw) = raw_rx.recv() => raw,
                            else => break,
                        };
                        if w.write_all(&bytes).await.is_err() {
                            break;
                        }
                    }
                });
                let mut lines = BufReader::new(r).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let v: Value = serde_json::from_str(&line).unwrap();
                    let method = v["method"].as_str().unwrap_or_default().to_string();
                    // `hello` with `framed`: the rest of the connection is frames (a viewer typing in).
                    if method == "hello" && v["params"]["framed"] == true {
                        let _ =
                            tx.send(json!({"jsonrpc": "2.0", "id": v["id"], "result": {"framed": true}}).to_string());
                        framed_fake(&f, lines.into_inner(), &raw_tx).await;
                        return;
                    }
                    let reply = match fake_answer(&f, &method, &v["params"]) {
                        Ok(r) => json!({"jsonrpc": "2.0", "id": v["id"], "result": r}),
                        Err(e) => json!({"jsonrpc": "2.0", "id": v["id"], "error": e}),
                    };
                    let _ = tx.send(reply.to_string());
                    if method == "events.subscribe" {
                        f.lock().unwrap().subscribers.push(tx.clone());
                    }
                }
            });
        }
    });
    fake
}

/// A fake core's framed connection: JSON-RPC on channel 0, and what a viewer types on its channel (5) recorded as a
/// `typed` call, until it sends CLOSE.
async fn framed_fake(f: &FakeCore, mut r: BufReader<tokio::net::unix::OwnedReadHalf>, out: &UnboundedSender<Vec<u8>>) {
    while let Ok(frame) = helper::read_frame(&mut r).await {
        match (frame.channel, frame.kind) {
            (0, helper::DATA) => {
                let v: Value = serde_json::from_slice(&frame.payload).unwrap();
                let reply = match fake_answer(f, v["method"].as_str().unwrap_or_default(), &v["params"]) {
                    Ok(r) => json!({"jsonrpc": "2.0", "id": v["id"], "result": r}),
                    Err(e) => json!({"jsonrpc": "2.0", "id": v["id"], "error": e}),
                };
                let _ = out.send(helper::encode(0, helper::DATA, reply.to_string().as_bytes()));
            }
            (5, helper::DATA) => {
                let text = String::from_utf8_lossy(&frame.payload).to_string();
                f.lock().unwrap().calls.push(("typed".into(), json!(text)));
            }
            (5, helper::CLOSE) => {
                f.lock().unwrap().calls.push(("left".into(), json!(null)));
                return;
            }
            _ => {}
        }
    }
}

/// Send every subscriber a notification: `event` with the next `seq` (the record changed to match), or as given.
fn push(fake: &FakeCore, method: &str, mut params: Value) {
    let mut f = fake.lock().unwrap();
    if method == "event" {
        f.seq += 1;
        params["seq"] = json!(f.seq);
        let (address, kind) =
            (params["terminal"].as_str().unwrap().to_string(), params["type"].as_str().unwrap().to_string());
        let i = f.terminals.iter().position(|t| t["address"] == address.as_str());
        let before = i.map(|i| f.terminals.remove(i));
        if let Some(after) = apply(before, &kind, &params["data"]) {
            f.terminals.push(after);
        }
    }
    let line = json!({"jsonrpc": "2.0", "method": method, "params": params}).to_string();
    f.subscribers.retain(|s| s.send(line.clone()).is_ok());
}

/// The node's side: every notification the plugin sent.
#[derive(Clone, Default)]
struct Node(Arc<StdMutex<Vec<(String, Value)>>>, Arc<tokio::sync::Notify>);

#[async_trait]
impl Handler for Node {
    async fn request(&self, _peer: &Peer, method: &str, _p: Value) -> Result<Value, RpcError> {
        Err(RpcError::method_not_found(method))
    }
    async fn notification(&self, _peer: &Peer, method: &str, p: Value) {
        self.0.lock().unwrap().push((method.to_string(), p));
        self.1.notify_waiters();
    }
}

impl Node {
    /// The first notification since `from` that `f` picks, waiting up to ten seconds.
    async fn wait(&self, from: usize, what: &str, f: impl Fn(&str, &Value) -> bool) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let notified = self.1.notified();
            if let Some((_, p)) = self.0.lock().unwrap().iter().skip(from).find(|(m, p)| f(m, p)) {
                return p.clone();
            }
            assert!(
                tokio::time::timeout_at(deadline, notified).await.is_ok(),
                "no {what}: {:?}",
                self.0.lock().unwrap()
            );
        }
    }

    fn count(&self) -> usize {
        self.0.lock().unwrap().len()
    }
}

/// The plugin, initialized as a node would, with herdr-core's socket at `socket` and Claude Code's registry in `claude`.
async fn started(socket: &Path, claude: &Path) -> (Peer, Node) {
    let (a, b) = tokio::io::duplex(1 << 20);
    let ((ar, aw), (br, bw)) = (tokio::io::split(a), tokio::io::split(b));
    let _ = fleetlayer_plugin::connect(ar, aw, Arc::new(Shared(Arc::new(Plugin::default()))));
    let node = Node::default();
    let (peer, _) = fleetlayer_plugin::connect(br, bw, Arc::new(node.clone()));
    let meta = NodeMeta {
        protocol: fleetlayer_protocol::PROTOCOL,
        contract: None,
        node: "laptop".into(),
        machine: "laptop".into(),
        user: "ada".into(),
        home: "/home/ada".into(),
        config: json!({"socket": socket, "claude_dir": claude}),
        fleet_hosts: None,
    };
    let init = InitializeRequest {
        protocol_version: fleetlayer_protocol::ACP_PROTOCOL,
        client_capabilities: Capabilities { meta: Some(ext::meta_with(meta_key::NODE, &meta)), ..Default::default() },
        client_info: None,
    };
    let _: Value = peer.request(acp::method::INITIALIZE, &init).await.unwrap();
    (peer, node)
}

async fn list(peer: &Peer) -> Vec<Value> {
    let v: Value = peer.request(acp::method::SESSION_LIST, &json!({})).await.unwrap();
    v["sessions"].as_array().cloned().unwrap_or_default()
}

fn calls(fake: &FakeCore, method: &str) -> Vec<Value> {
    fake.lock().unwrap().calls.iter().filter(|(m, _)| m == method).map(|(_, p)| p.clone()).collect()
}

/// Wait until the plugin has subscribed to the fake core's events.
async fn subscribed(fake: &FakeCore) {
    for _ in 0..200 {
        if !fake.lock().unwrap().subscribers.is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the plugin never subscribed to herdr-core's events");
}

/// Claude Code's registry, with `pid` registered as `session_id`.
fn register(dir: &Path, pid: u32, session_id: &str) {
    let sessions = dir.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let reg = json!({"pid": pid, "sessionId": session_id, "cwd": "/home/ada/app", "startedAt": 1, "kind": "interactive", "entrypoint": "cli"});
    std::fs::write(sessions.join(format!("{pid}.json")), reg.to_string()).unwrap();
}

#[tokio::test]
async fn an_agent_terminal_is_a_session_and_events_keep_it_current() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("hc.sock");
    register(dir.path(), 41, "c0ffee00-1111-2222-3333-444455556666");
    let fake = fake_core(
        &socket,
        vec![
            record("t1", &["zsh"], 30, None),
            record("t2", &["claude"], 41, Some("working")),
            record("box/t3", &["claude"], 41, Some("idle")),
        ],
    );
    let (peer, node) = started(&socket, dir.path()).await;

    let sessions = list(&peer).await;
    assert_eq!(sessions.len(), 1, "the shell and the other machine's terminal aren't sessions: {sessions:?}");
    let s = &sessions[0];
    assert_eq!(s["sessionId"], "c0ffee00-1111-2222-3333-444455556666");
    let meta = &s["_meta"]["fleetlayer.dev/session"];
    assert_eq!((meta["address"].as_str(), meta["status"].as_str()), (Some("t2"), Some("working")));
    assert_eq!((meta["tab"].as_str(), meta["harness"].as_str()), (Some("Fix the login page"), Some("claude")));
    assert_eq!(meta["opensIn"], "herdr-core");

    subscribed(&fake).await;
    // Its status changes: an update, with herdr-core's time of the change.
    let from = node.count();
    push(
        &fake,
        "event",
        json!({"type": "status", "terminal": "t2", "data": {"status": {"state": "idle", "app": "claude"}, "records": {}, "reported": true, "status_ms": 1_767_225_800_000u64}}),
    );
    let u = node.wait(from, "status update", |m, _| m == acp::method::SESSION_UPDATE).await;
    assert_eq!(u["sessionId"], "c0ffee00-1111-2222-3333-444455556666");
    let meta = &u["update"]["_meta"]["fleetlayer.dev/session"];
    assert_eq!(meta["status"], "idle");
    assert_eq!(meta["statusChangedAt"].as_str().map(|t| t.starts_with("2026-01-01T00:03:20")), Some(true), "{meta}");

    // A message isn't typed with terminal.send, which would send a person's old draft with it (sc-13524): the node
    // types it with SESSION_KEYS once the box reads empty.
    let deliver = json!({"sessionId": "x", "address": "t2", "deliveryId": "d1", "kind": "message",
        "from": {"label": "ci@laptop"}, "text": "the build passed"});
    let e = peer.request::<_, Value>(ext::method::SESSION_DELIVER, &deliver).await.unwrap_err();
    assert_eq!(e.code, code::NO_CHANNEL, "{}", e.message);
    assert!(calls(&fake, "terminal.send").is_empty());
    let sid = "c0ffee00-1111-2222-3333-444455556666";
    let screen: Value =
        peer.request(ext::method::SESSION_SCREEN, &json!({"sessionId": sid, "lines": 5})).await.unwrap();
    assert_eq!(screen, json!({"text": "earlier output\n\u{276f} ", "ansi": false}));
    assert_eq!(calls(&fake, "terminal.read"), [json!({"terminal": "t2", "lines": 5})]);
    let keys = json!({"sessionId": sid, "steps": [{"paste": "the build\npassed"}, {"key": "enter"}]});
    let _: Value = peer.request(ext::method::SESSION_KEYS, &keys).await.unwrap();
    let attach = calls(&fake, "terminal.attach");
    assert_eq!((attach[0]["terminal"].as_str(), attach[0]["resumed"].as_bool()), (Some("t2"), Some(true)));
    assert_eq!((attach[0]["cols"].as_u64(), attach[0]["rows"].as_u64()), (Some(120), Some(40)), "at its own size");
    for _ in 0..100 {
        if !calls(&fake, "left").is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(calls(&fake, "left").len(), 1, "it leaves the terminal once it has typed");
    // The fake records each frame as it reads it: both are in once it has read the CLOSE after them.
    assert_eq!(calls(&fake, "typed"), [json!("\u{1b}[200~the build\npassed\u{1b}[201~"), json!("\r")]);
    let e = peer
        .request::<_, Value>(ext::method::SESSION_KEYS, &json!({"sessionId": sid, "steps": [{"key": "no-such-key"}]}))
        .await
        .unwrap_err();
    assert!(e.message.contains("no-such-key"), "{}", e.message);

    // A stop presses the agent's stop key.
    peer.notify(acp::method::SESSION_CANCEL, &json!({"sessionId": "c0ffee00-1111-2222-3333-444455556666"}));
    for _ in 0..100 {
        if !calls(&fake, "terminal.interrupt").is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(calls(&fake, "terminal.interrupt")[0]["terminal"], "t2");

    // The terminal finishes: the session ended.
    let from = node.count();
    push(
        &fake,
        "event",
        json!({"type": "finished", "terminal": "t2", "data": {"reason": "exited", "exit_code": 0, "signal": null, "finished_ms": 1}}),
    );
    let end = node.wait(from, "session end", |m, _| m == ext::method::SESSION_ENDED).await;
    assert_eq!(end["sessionId"], "c0ffee00-1111-2222-3333-444455556666");
    assert_eq!(end["how"]["kind"], "agent_exited");
    assert_eq!(end["how"]["terminalClosed"], true);
}

#[tokio::test]
async fn missed_replaces_the_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("hc.sock");
    let fake = fake_core(
        &socket,
        vec![record("t1", &["codex"], 50, Some("working")), record("t2", &["codex"], 51, Some("idle"))],
    );
    let (peer, node) = started(&socket, dir.path()).await;
    assert_eq!(list(&peer).await.len(), 2);
    subscribed(&fake).await;

    // It fell behind: t1 went idle and t2 went while it wasn't listening.
    let from = node.count();
    let t1 = record("t1", &["codex"], 50, Some("idle"));
    push(&fake, "missed", json!({"seq": 57, "terminals": [t1]}));
    let end = node.wait(from, "t2's end", |m, _| m == ext::method::SESSION_ENDED).await;
    assert_eq!(end["sessionId"], "@t2");
    let u = node.wait(from, "t1's update", |m, p| m == acp::method::SESSION_UPDATE && p["sessionId"] == "@t1").await;
    assert_eq!(u["update"]["_meta"]["fleetlayer.dev/session"]["status"], "idle");

    // An event the snapshot already holds is dropped; a later one counts.
    let stale = json!({"jsonrpc": "2.0", "method": "event", "params": {"seq": 50, "type": "status", "terminal": "t1", "data": {"status": {"state": "working"}}}});
    let newer = json!({"jsonrpc": "2.0", "method": "event", "params": {"seq": 58, "type": "status", "terminal": "t1", "data": {"status": {"state": "blocked"}}}});
    let from = node.count();
    fake.lock().unwrap().subscribers.retain(|s| s.send(stale.to_string()).is_ok() && s.send(newer.to_string()).is_ok());
    let u = node.wait(from, "t1's update", |m, _| m == acp::method::SESSION_UPDATE).await;
    assert_eq!(u["update"]["_meta"]["fleetlayer.dev/session"]["status"], "blocked", "the stale working was dropped");
}

#[tokio::test]
async fn opening_runs_the_agent_and_closing_kills_it() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("hc.sock");
    register(dir.path(), 99, "9a9a9a9a-0000-1111-2222-333344445555");
    let fake = fake_core(&socket, vec![]);
    let (peer, _node) = started(&socket, dir.path()).await;
    let open = json!({"label": "login fix", "cwd": "/home/ada/app", "harness": "claude", "args": ["--name", "login fix"], "prompt": "fix the login page"});
    let opened: Value = peer.request(ext::method::SESSION_OPEN, &open).await.unwrap();
    assert_eq!(opened["address"], "t9");
    assert_eq!(opened["sessionId"], "9a9a9a9a-0000-1111-2222-333344445555");
    assert!(opened.get("promptError").is_none(), "{opened}");
    let run = &calls(&fake, "terminal.run")[0];
    assert_eq!(run["argv"], json!(["claude", "--name", "login fix"]));
    assert_eq!(run["labels"][hc::TAB_LABEL], "login fix");
    assert_eq!(calls(&fake, "terminal.send"), [json!({"terminal": "t9", "text": "fix the login page"})]);

    let sessions = list(&peer).await;
    assert_eq!(sessions[0]["_meta"]["fleetlayer.dev/session"]["tab"], "login fix");
    let _: Value = peer
        .request(acp::method::SESSION_CLOSE, &json!({"sessionId": "9a9a9a9a-0000-1111-2222-333344445555"}))
        .await
        .unwrap();
    assert_eq!(calls(&fake, "terminal.kill"), [json!({"terminal": "t9"})]);
    let e = peer.request::<_, Value>(acp::method::SESSION_CLOSE, &json!({"sessionId": "@t404"})).await.unwrap_err();
    assert_eq!(e.code, code::NOT_HERE);
}

#[tokio::test]
async fn a_core_that_isnt_running_is_reported_and_picked_up_when_it_starts() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("hc.sock");
    let (peer, node) = started(&socket, dir.path()).await;
    assert!(list(&peer).await.is_empty(), "no core: no sessions, and no failure");
    let s = node.wait(0, "stopped status", |m, _| m == ext::method::PLUGIN_STATUS).await;
    assert_eq!((s["problem"].is_null(), s["detail"]["core"].as_str()), (true, Some("stopped")));
    assert_eq!(s["detail"]["note"], STOPPED_NOTE);

    // The core starts: the plugin subscribes, says so, and has the node list again.
    let from = node.count();
    let fake = fake_core(&socket, vec![record("t1", &["claude"], 60, Some("idle"))]);
    subscribed(&fake).await;
    let s = node.wait(from, "running status", |m, _| m == ext::method::PLUGIN_STATUS).await;
    assert_eq!(s["detail"]["core"], "running");
    node.wait(from, "a new list", |m, _| m == ext::method::SESSIONS_CHANGED).await;
    assert_eq!(list(&peer).await.len(), 1);
}
