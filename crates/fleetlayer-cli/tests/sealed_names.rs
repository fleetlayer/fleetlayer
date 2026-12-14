//! Sealed session names end to end (sc-9581, docs/envelopes.md): a control plane with `sealed_names: true` and two
//! nodes, `alpha` and `beta`, each with a Claude Code session the node knows (a registry file and a messaging socket
//! this test listens on), and on `beta` a private tmux whose agents are a fake `claude`. The sessions message each
//! other across the nodes, `alpha` starts a session on `beta` by tab, messages it by tab, hands work off to a new tab
//! there, and resumes a session there. Then the plane's database (with its WAL) and its log are searched for every
//! tab, title and folder the sessions had: none may be there, while `alpha` still shows `beta`'s names, opened from
//! their sealed directory entries.
//!
//! Each node trusts the other's keys only once they're anchored at the sign-in service, which this test doesn't run:
//! it writes the anchored pins into each node's `known-keys.json` itself, as a sign-in check would have, from the keys
//! the fleet lists (there's no command that anchors without the sign-in service). With `summaries: {same_owner: true}`,
//! a node seals names only to nodes with its own owner (sc-10322), which it asks the sign-in service for: a stand-in
//! answers that one person owns both.
//!
//! The tmux half is skipped when tmux isn't installed, unless FLEETLAYER_REQUIRE_TMUX is set (CI sets it). Run it alone
//! with `scripts/on-dev test -p fleetlayer-cli --test sealed_names -- --nocapture`.

#![cfg(unix)]

mod common;
#[path = "common/fleet.rs"]
mod fleet;

use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use fleet::{Machine, Stop, free_port, next_message, text, wait_until};
use serde_json::{Value, json};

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
reg() {
  printf '{"pid":%s,"sessionId":"%s","status":"%s","name":"%s","nameSource":"user","cwd":"%s"}' $$ "$ID" "$1" "$NAME" "$PWD" > "SESSIONS/$$.tmp"
  mv "SESSIONS/$$.tmp" "SESSIONS/$$.json"
}
reg idle
printf 'ready> '
while IFS= read -r line; do
  [ "$line" = exit ] && { rm -f "SESSIONS/$$.json"; exit 0; }
  echo "heard: $line"
  printf 'ready> '
done
"#;

/// The fingerprint the sign-in service names a workload key by.
fn fingerprint(sign_key: &str) -> String {
    let raw = fleetlayer_secrets::workload::public_key(sign_key).unwrap();
    fleetlayer_secrets::workload::fingerprint(&raw)
}

/// The workload key the stand-in sign-in service has pinned for each node, by name, as the test anchors them.
type Kids = std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>;

/// A stand-in sign-in service that answers `POST /workload/owner` for any node: pinned, owned by one person, for the
/// key in `kids` (a node takes another's owner only for the key it anchored, sc-10404). The rest (a node posting its
/// binding) gets an empty answer.
fn owner_service(kids: Kids) -> u16 {
    use base64::Engine;
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let (mut first, mut length) = (String::new(), 0usize);
            let _ = reader.read_line(&mut first);
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0; length.min(64 * 1024)];
            let _ = reader.read_exact(&mut body);
            let answer = if first.starts_with("POST /workload/owner ") {
                // The form's `request` is base64url JSON (no characters a form escapes); its `aud` is the node asked about.
                let form = String::from_utf8_lossy(&body);
                let request = form.split('&').find_map(|kv| kv.strip_prefix("request=")).unwrap_or_default();
                let req: Value = base64::engine::general_purpose::URL_SAFE_NO_PAD
                    .decode(request)
                    .ok()
                    .and_then(|b| serde_json::from_slice(&b).ok())
                    .unwrap_or_default();
                // Asked about itself, a node gets its own key's pin, which the answer names; about another, that node's.
                let kid = if req["aud"] == req["node"] {
                    req["kid"].clone()
                } else {
                    let kids = kids.lock().unwrap_or_else(|e| e.into_inner());
                    req["aud"].as_str().and_then(|n| kids.get(n)).map_or(Value::Null, |k| json!(k))
                };
                json!({"node": req["aud"], "kid": kid, "pinned": true, "owner": "p_one", "ownerAt": 1})
            } else {
                json!({})
            };
            let text = answer.to_string();
            let mut stream = reader.into_inner();
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                text.len()
            );
        }
    });
    port
}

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

#[test]
fn with_names_sealed_the_plane_holds_no_session_names() {
    // By its full path: the node's PATH is only this machine's own folders and the system's.
    let tmux_program = std::env::var("FLEETLAYER_TMUX").unwrap_or_else(|_| {
        let found = Command::new("sh").args(["-c", "command -v tmux"]).output().ok();
        found
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|p| !p.is_empty())
            .unwrap_or("tmux".into())
    });
    let tmux_found = Command::new(&tmux_program).arg("-V").output().is_ok_and(|o| o.status.success());
    if !tmux_found {
        assert!(std::env::var_os("FLEETLAYER_REQUIRE_TMUX").is_none(), "tmux isn't installed, and CI needs it");
        eprintln!("tmux isn't installed: the start, handoff and resume are left out");
    }
    let root = tempfile::Builder::new().prefix("flseal").tempdir().unwrap();
    let alpha = Machine::new(root.path(), "alpha", "sealed-", bin_dir());
    let beta = Machine::new(root.path(), "beta", "sealed-", bin_dir());
    let (port, ah) = (free_port(), alpha.home.display().to_string());

    // The control plane, on alpha's machine, sealing names.
    alpha.write(".local/state/fleetlayer/control/admin-token", &"a".repeat(64));
    alpha.write(".local/state/fleetlayer/control/audit-key", &"k".repeat(64));
    alpha.write(
        ".config/fleetlayer/control.yaml",
        &format!(
            "db: {ah}/.local/state/fleetlayer/control/control.db\nlisten: 127.0.0.1:{port}\nhooks_listen: 127.0.0.1:{}\nadmin_token_file: {ah}/.local/state/fleetlayer/control/admin-token\naudit_key_file: {ah}/.local/state/fleetlayer/control/audit-key\nsealed_names: true\n",
            free_port()
        ),
    );
    alpha.write("policy.yaml", "version: 2\ndefault: allow\nask: []\n");
    alpha.control_cli(&["acl", "apply", alpha.home.join("policy.yaml").to_str().unwrap()]);

    // The nodes, each asking the stand-in sign-in service for owners. Beta also runs a private tmux whose `claude` is
    // the fake.
    let kids = Kids::default();
    let issuer = format!("http://127.0.0.1:{}", owner_service(kids.clone()));
    let tmux_socket = format!("fl-seal-{}", std::process::id());
    for m in [&alpha, &beta] {
        let name = m.instance.trim_start_matches("sealed-");
        let token = String::from_utf8(alpha.control_cli(&["node", "add", name]).stdout).unwrap();
        m.write(".config/fleetlayer/node-token", token.trim());
        let h = m.home.display().to_string();
        let tmux = if tmux_found && name == "beta" {
            format!(
                "  - name: tmux\n    command: fleetlayer-tmux\n    config:\n      program: {tmux_program}\n      socket: {tmux_socket}\n      shell: /bin/sh\n"
            )
        } else {
            String::new()
        };
        m.write(
            ".config/fleetlayer/node.yaml",
            &format!(
                "name: {name}\nskills: false\nidentity:\n  issuer: {issuer}\nsummaries:\n  same_owner: true\ncontrol:\n  url: \"ws://127.0.0.1:{port}/v1/link\"\n  token_file: {h}/.config/fleetlayer/node-token\nplugins:\n  - name: claude-code\n    command: fleetlayer-claude-code\n    config:\n      hooks: false\n{tmux}"
            ),
        );
        std::fs::create_dir_all(m.home.join("tmp")).unwrap();
        std::fs::create_dir_all(m.home.join(".claude/sessions")).unwrap();
    }
    let sessions = beta.home.join(".claude/sessions").display().to_string();
    beta.write("bin/claude", &FAKE.replace("SESSIONS", &sessions));
    std::fs::set_permissions(beta.home.join("bin/claude"), std::os::unix::fs::PermissionsExt::from_mode(0o755))
        .unwrap();
    beta.write(".profile", &format!("PATH=\"{}:$PATH\"\nexport PATH\n", beta.home.join("bin").display()));
    let _tmux = Tmux { program: tmux_program.clone(), socket: tmux_socket.clone(), env_home: beta.home.clone() };

    alpha.service("start", "control");
    let mut stop = Stop(vec![(&alpha, "control")]);
    alpha.service("start", "node");
    stop.0.insert(0, (&alpha, "node"));
    beta.service("start", "node");
    stop.0.insert(0, (&beta, "node"));
    common::wait_linked(
        "both nodes to link",
        &[
            (&alpha.home, &|| alpha.fleetlayer(&["--json", "status"])),
            (&beta.home, &|| beta.fleetlayer(&["--json", "status"])),
        ],
    );

    // Each node anchors the other's keys, as the sign-in service's check would have: its age keys as the fleet
    // lists them, and the fingerprint of the sign key it signs envelopes with.
    let mut keys: Vec<(String, Value)> = vec![];
    wait_until("both nodes' keys in the fleet", 60, || {
        let f = alpha.fleet();
        keys = f["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|n| n["signKey"].is_string() && n["pqPublicKey"].is_string() && n["publicKey"].is_string())
            .map(|n| (n["name"].as_str().unwrap_or_default().to_string(), n.clone()))
            .collect();
        keys.len() == 2
    });
    let now = jiff::Timestamp::now().as_second();
    for (name, n) in &keys {
        kids.lock().unwrap().insert(name.clone(), fingerprint(n["signKey"].as_str().unwrap()));
    }
    for (m, me) in [(&alpha, "alpha"), (&beta, "beta")] {
        let mut pins = serde_json::Map::new();
        for (name, n) in keys.iter().filter(|(name, _)| name != me) {
            pins.insert(
                name.clone(),
                json!({"x25519": n["publicKey"], "pq": n["pqPublicKey"], "pq_seen": now,
                    "anchored": {"checked": now, "binding_at": now, "issuer": "https://sign-in.test",
                        "key": fingerprint(n["signKey"].as_str().unwrap())}}),
            );
        }
        m.write(".local/state/fleetlayer/known-keys.json", &Value::Object(pins).to_string());
    }

    // Two Claude Code sessions, one on each node, with names and folders that appear nowhere else.
    let one = "11111111-2222-4333-8444-000000000001";
    let two = "11111111-2222-4333-8444-000000000002";
    let folder_one = alpha.home.join("work-quokka-one");
    let folder_two = beta.home.join("work-quokka-two");
    std::fs::create_dir_all(&folder_one).unwrap();
    std::fs::create_dir_all(&folder_two).unwrap();
    let rx_one = alpha.claude_session(one, "zebratitle-one", &folder_one);
    let rx_two = beta.claude_session(two, "zebratitle-two", &folder_two);
    wait_until("the control plane to list both sessions", 60, || {
        let f = alpha.fleet();
        let ids: Vec<&str> =
            f["sessions"].as_array().into_iter().flatten().filter_map(|s| s["sessionId"].as_str()).collect();
        ids.contains(&one) && ids.contains(&two)
    });

    // Alpha shows beta's session by the title it opened from beta's sealed entry: the names are there, just sealed.
    wait_until("alpha to open beta's directory entry", 90, || {
        let f = alpha.fleet();
        f["sessions"].as_array().into_iter().flatten().any(|s| s["sessionId"] == two && s["title"] == "zebratitle-two")
    });

    // Messages both ways, as the sessions.
    let out = alpha.as_session(one, &["msg", "send", "--to", &format!("{two}@beta"), "hello beta, from one"]);
    assert!(out.status.success(), "{}", text(&out));
    let got = next_message(&rx_two);
    assert!(got.contains("hello beta, from one"), "{got}");
    let out = beta.as_session(two, &["msg", "send", "--to", &format!("{one}@alpha"), "hello alpha, from two"]);
    assert!(out.status.success(), "{}", text(&out));
    let got = next_message(&rx_one);
    assert!(got.contains("hello alpha, from two"), "{got}");

    // A session watching itself by subscription, and reading its events: named by its ID.
    let out = alpha.as_session(one, &["subscribe", "ci", "--subject", "example/repo"]);
    assert!(out.status.success(), "{}", text(&out));
    let out = alpha.as_session(one, &["events"]);
    assert!(out.status.success(), "{}", text(&out));

    let mut tabs = vec![];
    if tmux_found {
        // A session started on beta by tab, from alpha's session: the tab goes sealed to beta, and comes back sealed.
        let folder_start = beta.home.join("work-start");
        std::fs::create_dir_all(&folder_start).unwrap();
        let out = alpha.as_session(
            one,
            &[
                "--json",
                "session",
                "start",
                "--on",
                "beta",
                "--tab",
                "zebratab-two",
                "--cwd",
                folder_start.to_str().unwrap(),
            ],
        );
        assert!(out.status.success(), "{}", text(&out));
        let started: Value = serde_json::from_slice(&out.stdout).unwrap();
        eprintln!("started on beta: {started}");
        assert_eq!(started["tab"], "zebratab-two", "the tab, opened from beta's sealed answer: {started}");
        let started_id = started["sessionId"].as_str().unwrap_or_default().to_string();
        tabs.push("zebratab-two");

        // By its tab, from alpha: a sealed address only beta opens.
        let out = alpha.as_session(one, &["msg", "send", "--to", "zebratab-two@beta", "hello tab"]);
        // The stand-in draws no input box Fleetlayer reads, so the message is held for it (exit 75) rather than typed:
        // either way the sealed address reached the session.
        assert!(out.status.success() || out.status.code() == Some(75), "{}", text(&out));

        // One's work handed to a new tab on beta.
        let out = alpha.as_session(
            one,
            &[
                "session",
                "handoff",
                "--to",
                "beta",
                "--tab",
                "zebratab-three",
                "--cwd",
                folder_start.to_str().unwrap(),
                "--note",
                "the tests pass; deploy next",
            ],
        );
        assert!(out.status.success(), "{}", text(&out));
        tabs.push("zebratab-three");

        // The started session closed, then resumed by its ID, in a tab named afresh.
        if !started_id.is_empty() {
            let out = alpha.as_session(one, &["session", "close", "zebratab-two@beta", "--why", "done for now"]);
            assert!(out.status.success(), "{}", text(&out));
            wait_until("the closed session to end", 60, || {
                let f = alpha.fleet();
                !f["sessions"].as_array().into_iter().flatten().any(|s| {
                    s["sessionId"] == started_id.as_str() && s["ended"].is_null() && s["meta"]["running"] != false
                })
            });
            let out = alpha.as_session(
                one,
                &[
                    "session",
                    "resume",
                    &started_id,
                    "--on",
                    "beta",
                    "--tab",
                    "zebratab-four",
                    "--cwd",
                    folder_start.to_str().unwrap(),
                ],
            );
            assert!(out.status.success(), "{}", text(&out));
            tabs.push("zebratab-four");
        }
        // Beta's own view has the tabs: they exist, and only the plane mustn't see them.
        let local = text(&beta.fleetlayer(&["sessions"]));
        assert!(local.contains("zebratab-three"), "{local}");
    }

    // Everything the plane wrote: its database, write-ahead log and log file.
    std::thread::sleep(Duration::from_secs(2));
    let state = alpha.home.join(".local/state/fleetlayer");
    let mut plane = Vec::new();
    for f in ["control/control.db", "control/control.db-wal", "control/control.db-shm", "run/control.log"] {
        plane.extend(std::fs::read(state.join(f)).unwrap_or_default());
    }
    assert!(plane.len() > 10_000, "the control plane's files are where this test looks");
    let haystack = String::from_utf8_lossy(&plane);
    // The session IDs are there (the plane works with them), so a miss below isn't a search in the wrong place.
    assert!(haystack.contains(two), "the control plane's files hold session IDs");
    let mut names = vec!["zebratitle-one", "zebratitle-two", "work-quokka-one", "work-quokka-two"];
    names.extend(tabs);
    // Left out on purpose: `work-start`, the folder a start runs in, which a start still sends in the clear
    // (docs/envelopes.md, sc-10058).
    eprintln!("searched the control plane's {} bytes for {names:?}", plane.len());
    for name in names {
        assert!(!haystack.contains(name), "the control plane's files hold {name:?}");
    }
    drop(stop);
}
