//! An image an agent shows, read by a person's device through a real control plane, node and Claude Code plugin
//! (`GET /v1/sessions/image`, docs/protocol.md). Run it alone with
//! `scripts/on-dev test -p fleetlayer-cli --test images -- --nocapture`.

use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

fn bin_dir() -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_BIN_EXE_fleetlayer")).parent().unwrap().to_path_buf();
    for b in ["fleetlayer-control", "fleetlayer-node", "fleetlayer-claude-code"] {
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

struct Machine {
    home: PathBuf,
}

impl Machine {
    fn command(&self, program: &str) -> Command {
        let dir = bin_dir();
        let mut c = Command::new(dir.join(program));
        c.env("HOME", &self.home)
            .env("FLEETLAYER_INSTANCE", "img-laptop")
            .env("FLEETLAYER_MOVE_SERVICES", "process")
            .env("PATH", format!("{}:/usr/bin:/bin", dir.display()))
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_RUNTIME_DIR")
            .env_remove("FLEETLAYER_CONFIG")
            .env_remove("FLEETLAYER_SOCKET")
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .env_remove("FLEETLAYER_SESSION_ADDRESS")
            .env_remove("HERDR_PANE_ID")
            .current_dir(&self.home);
        c
    }

    fn fleetlayer(&self, args: &[&str]) -> Output {
        self.command("fleetlayer").args(args).output().unwrap()
    }

    fn control(&self, args: &[&str]) -> String {
        let out = self
            .command("fleetlayer-control")
            .arg("--config")
            .arg(self.home.join(".config/fleetlayer/control.yaml"))
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    fn write(&self, rel: &str, bytes: &[u8]) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let p = self.home.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, bytes).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        p
    }

    fn service(&self, verb: &str, component: &str) {
        let out = self.fleetlayer(&["move-receive", "service", verb, component]);
        assert!(verb != "start" || out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        self.service("stop", "node");
        self.service("stop", "control");
    }
}

/// `GET` as the device: `(status, body)`.
fn get(port: u16, token: &str, path: &str, query: &[(&str, &str)]) -> (u16, serde_json::Value) {
    let mut c = Command::new("/usr/bin/curl");
    c.args(["-sS", "-G", "-o", "-", "-w", "\n%{http_code}", "-H", &format!("Authorization: Bearer {token}")]);
    for (k, v) in query {
        c.arg("--data-urlencode").arg(format!("{k}={v}"));
    }
    let out = c.arg(format!("http://127.0.0.1:{port}{path}")).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let (body, status) = text.rsplit_once('\n').unwrap_or(("", &text));
    (status.trim().parse().unwrap_or(0), serde_json::from_str(body).unwrap_or(serde_json::Value::String(body.into())))
}

fn record(kind: &str, content: serde_json::Value) -> String {
    format!("{}\n", serde_json::json!({"type": kind, "message": {"role": kind, "content": content}}))
}

#[test]
fn a_device_reads_an_image_an_agent_shows_and_nothing_else() {
    use base64::Engine;
    let root = tempfile::Builder::new().prefix("flimg").tempdir().unwrap();
    let laptop = Machine { home: root.path().join("laptop") };
    std::fs::create_dir_all(&laptop.home).unwrap();
    let h = laptop.home.display().to_string();
    let port = free_port();
    laptop.write(".local/state/fleetlayer/control/admin-token", "a".repeat(64).as_bytes());
    laptop.write(".local/state/fleetlayer/control/audit-key", "k".repeat(64).as_bytes());
    laptop.write(
        ".config/fleetlayer/control.yaml",
        format!(
            "db: {h}/.local/state/fleetlayer/control/control.db\nlisten: 127.0.0.1:{port}\nhooks_listen: 127.0.0.1:{}\nadmin_token_file: {h}/.local/state/fleetlayer/control/admin-token\naudit_key_file: {h}/.local/state/fleetlayer/control/audit-key\n",
            free_port()
        )
        .as_bytes(),
    );
    // A person with a device, who owns the node.
    let code = laptop.control(&["invite", "add", "--handle", "sam", "--role", "admin"]);
    laptop.control(&["invite", "redeem", code.lines().last().unwrap().trim(), "--new", "Sam"]);
    let node_token = laptop.control(&["node", "add", "laptop", "--owner", "sam"]);
    let device = laptop.control(&["device", "add", "sam", "--label", "Sam's phone"]);
    laptop.write("policy.yaml", b"version: 2\ndefault: allow\nask: []\n");
    laptop.control(&["acl", "apply", laptop.home.join("policy.yaml").to_str().unwrap()]);

    // A Claude Code conversation that shows one image, names a file that isn't one, and pastes a path in prose.
    let png: Vec<u8> = [&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A][..], &vec![7u8; 1_500_000]].concat();
    let shot = laptop.write("work/shots/settings page.png", &png);
    let secret = laptop.write("work/.env", b"TOKEN=abc");
    let notes = laptop.write("work/notes.png", b"not an image at all");
    let (shot, secret, notes) = (shot.to_str().unwrap(), secret.to_str().unwrap(), notes.to_str().unwrap());
    let session = "11111111-2222-4333-8444-555555555555";
    let first = record("user", serde_json::json!(format!("show me the page, and ![x]({secret})")));
    let second = record(
        "assistant",
        serde_json::json!([{"type": "text", "text": format!("Here it is:\n\n![The settings page]({shot})\n\n![notes]({notes})\n\nThe env file is {secret}.")}]),
    );
    laptop.write(&format!(".claude/projects/-work/{session}.jsonl"), format!("{first}{second}").as_bytes());
    let at = first.len().to_string();

    laptop.write(".config/fleetlayer/node-token", node_token.as_bytes());
    laptop.write(
        ".config/fleetlayer/node.yaml",
        format!(
            "name: laptop\nskills: false\ncontrol:\n  url: \"ws://127.0.0.1:{port}/v1/link\"\n  token_file: {h}/.config/fleetlayer/node-token\nplugins:\n  - name: claude-code\n    command: fleetlayer-claude-code\n    config:\n      hooks: false\n"
        )
        .as_bytes(),
    );
    laptop.service("start", "control");
    laptop.service("start", "node");
    let to = format!("{session}@laptop");

    // The message as the phone gets it: the image line is in the item's text, at the record's offset.
    let until = Instant::now() + Duration::from_secs(40);
    let timeline = loop {
        let (status, v) = get(port, &device, "/v1/sessions/timeline", &[("to", &to)]);
        if status == 200 {
            break v;
        }
        assert!(Instant::now() < until, "the timeline never answered: {status} {v}");
        std::thread::sleep(Duration::from_millis(300));
    };
    let item = timeline["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["kind"] == "assistant")
        .unwrap_or_else(|| panic!("no assistant item: {timeline}"));
    assert_eq!(item["id"].as_str().unwrap().split('.').next(), Some(at.as_str()), "{item}");
    assert!(item["text"].as_str().unwrap().contains(&format!("![The settings page]({shot})")), "{item}");

    // The image, in pieces, whole.
    let image = |path: &str, at: &str, offset: usize| {
        get(
            port,
            &device,
            "/v1/sessions/image",
            &[("to", &to), ("at", at), ("path", path), ("offset", &offset.to_string())],
        )
    };
    let mut got = vec![];
    let mut calls = 0;
    loop {
        let (status, v) = image(shot, &at, got.len());
        assert_eq!(status, 200, "{v}");
        assert_eq!((v["type"].as_str(), v["size"].as_u64()), (Some("png"), Some(png.len() as u64)), "{v}");
        let piece = base64::engine::general_purpose::STANDARD.decode(v["data"].as_str().unwrap()).unwrap();
        assert!(!piece.is_empty() && piece.len() <= 1 << 20);
        got.extend(piece);
        calls += 1;
        if got.len() >= png.len() {
            break;
        }
    }
    assert!(got == png && calls == 2, "{calls} calls, {} bytes", got.len());

    // Nothing else: a path the message only mentions, one the person typed, a file that isn't an image, a record
    // that doesn't show it, a relative path, and no token.
    for (what, path, at) in [
        ("a path in prose", secret, at.as_str()),
        ("a file that isn't an image", notes, at.as_str()),
        ("the wrong record", shot, "0"),
        ("the person's own line", secret, "0"),
        ("a file nothing names", "/etc/hosts", at.as_str()),
    ] {
        let (status, v) = image(path, at, 0);
        assert_eq!(status, 404, "{what}: {v}");
        assert!(!v.to_string().contains("TOKEN=abc"), "{what}: {v}");
    }
    assert_eq!(image("shots/settings page.png", &at, 0).0, 400);
    assert_eq!(get(port, "fld_wrong", "/v1/sessions/image", &[("to", &to), ("at", &at), ("path", shot)]).0, 401);
}
