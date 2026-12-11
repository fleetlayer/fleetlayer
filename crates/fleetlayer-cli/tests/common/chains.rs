//! What the end-to-end tests of device chains and chain-signed approvals share (`#[path = "common/chains.rs"] mod
//! chains;`): a command on a terminal of its own, the control plane's approval requests, and plain HTTP to it.

#![allow(dead_code, reason = "each test that includes this uses only some of it")]

use std::io::{Read, Write};
use std::process::Output;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use super::fleet::Machine;

/// The passphrase every test device's keys are under.
pub const PASS: &str = "correct horse battery staple";

/// Everything a command printed, standard output first.
pub fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

/// A command that must succeed: its standard output.
pub fn ok(what: &str, o: Output) -> String {
    let t = text(&o);
    assert!(o.status.success(), "{what}: {t}");
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// A command on a terminal of its own, which the test reads and types into.
pub struct Tty {
    rx: Receiver<String>,
    seen: String,
    all: String,
    writer: Box<dyn Write + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    _master: Box<dyn portable_pty::MasterPty + Send>,
}

/// How long a terminal waits for a line before the test fails, showing what it did see.
const TTY_WAIT: Duration = Duration::from_secs(90);

impl Tty {
    /// `fleetlayer <args>` on machine `m`, with `m`'s environment and `env` besides, its terminal a new pty that is
    /// its controlling terminal (so `/dev/tty` is the test's).
    pub fn spawn(m: &Machine, args: &[&str], env: &[(&str, &str)]) -> Tty {
        use portable_pty::{CommandBuilder, PtySize, native_pty_system};
        let base = m.command("fleetlayer");
        let mut c = CommandBuilder::new(base.get_program());
        c.args(args);
        for (k, v) in base.get_envs() {
            match v {
                Some(v) => c.env(k, v),
                None => c.env_remove(k),
            }
        }
        for (k, v) in env {
            c.env(k, v);
        }
        c.cwd(&m.home);
        let pair =
            native_pty_system().openpty(PtySize { rows: 50, cols: 500, pixel_width: 0, pixel_height: 0 }).unwrap();
        let child = pair.slave.spawn_command(c).unwrap();
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().unwrap();
        let writer = pair.master.take_writer().unwrap();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let mut b = [0u8; 4096];
            loop {
                match reader.read(&mut b) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => {
                        if tx.send(String::from_utf8_lossy(&b[..n]).into_owned()).is_err() {
                            return;
                        }
                    }
                }
            }
        });
        Tty { rx, seen: String::new(), all: String::new(), writer, child, _master: pair.master }
    }

    /// Wait for `what` on the terminal; what came before it.
    pub fn expect(&mut self, what: &str) -> String {
        let until = Instant::now() + TTY_WAIT;
        loop {
            if let Some(at) = self.seen.find(what) {
                let out = self.seen[..at].to_string();
                self.seen.drain(..at + what.len());
                return out;
            }
            match self.rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(s) => {
                    self.all.push_str(&s);
                    self.seen.push_str(&s);
                }
                Err(_) => panic!("waited for {what:?}; the terminal showed:\n{}", self.all),
            }
        }
    }

    /// The rest of the line after `what`.
    pub fn after(&mut self, what: &str) -> String {
        self.expect(what);
        self.expect("\n").trim().to_string()
    }

    pub fn send(&mut self, line: &str) {
        write!(self.writer, "{line}\r").unwrap();
        self.writer.flush().unwrap();
    }

    /// Wait for it to end: whether it succeeded, and everything its terminal showed.
    pub fn finish(mut self) -> (bool, String) {
        let until = Instant::now() + TTY_WAIT;
        loop {
            match self.rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(s) => self.all.push_str(&s),
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {
                    let _ = self.child.kill();
                    panic!("it didn't end; the terminal showed:\n{}", self.all)
                }
            }
        }
        let status = self.child.wait().unwrap();
        (status.success(), self.all)
    }
}

/// One request as `fleetlayer-control approvals list --all` shows it.
#[derive(Debug, Clone)]
pub struct Request {
    pub id: String,
    pub status: String,
    pub target: String,
}

pub fn requests(plane: &Machine) -> Vec<Request> {
    let listing = String::from_utf8_lossy(&plane.control_cli(&["approvals", "list", "--all"]).stdout).into_owned();
    let mut out: Vec<Request> = vec![];
    for line in listing.lines() {
        let mut words = line.split_whitespace();
        if line.starts_with("ap_") {
            let (id, status) = (words.next().unwrap_or_default(), words.next().unwrap_or_default());
            out.push(Request { id: id.into(), status: status.into(), target: String::new() });
        } else if let Some(terms) = line.trim().strip_prefix("rule terms: ")
            && let Some(last) = out.last_mut()
        {
            last.target = terms.split_whitespace().last().unwrap_or_default().to_string();
        }
    }
    out
}

/// The new request for `target`, not one of `known`, once the control plane lists it, while `run` waits for it. A run
/// that ends first fails the test with what it said.
pub fn new_request(plane: &Machine, target: &str, known: &[String], run: &mut std::process::Child) -> Request {
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        let all = requests(plane);
        // A run's target carries the hash of what it runs: `command:echo@a#<hash>`.
        let ours = |r: &&Request| r.target.split('#').next() == Some(target) && !known.contains(&r.id);
        if let Some(r) = all.iter().find(ours) {
            return r.clone();
        }
        if run.try_wait().unwrap().is_some() {
            let mut err = String::new();
            run.stderr.take().unwrap().read_to_string(&mut err).unwrap();
            panic!("the run ended before asking for {target}: {err}\nrequests: {all:?}");
        }
        assert!(Instant::now() < until, "no request for {target}; requests: {all:?}");
        std::thread::sleep(Duration::from_millis(250));
    }
}

pub fn status_of(plane: &Machine, id: &str) -> String {
    requests(plane).into_iter().find(|r| r.id == id).map(|r| r.status).unwrap_or_default()
}

/// POST `body` to `path` on the control plane at `port` with `headers`, over plain HTTP: its status and body.
pub fn post(port: u16, path: &str, headers: &[(&str, &str)], body: &str) -> (u16, String) {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut req = format!(
        "POST {path} HTTP/1.1\r\nhost: 127.0.0.1:{port}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n",
        body.len()
    );
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(body);
    s.write_all(req.as_bytes()).unwrap();
    let mut reply = String::new();
    s.read_to_string(&mut reply).unwrap();
    let status = reply.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let body = reply.split_once("\r\n\r\n").map(|(_, b)| b.to_string()).unwrap_or_default();
    (status, body)
}

/// GET `path` on the control plane at `port`: its status and body.
pub fn get(port: u16, path: &str) -> (u16, String) {
    get_as(port, path, None)
}

/// GET `path` on the control plane at `port`, with `token` as its bearer when given: its status and body.
pub fn get_as(port: u16, path: &str, token: Option<&str>) -> (u16, String) {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let auth = token.map(|t| format!("authorization: Bearer {t}\r\n")).unwrap_or_default();
    let req = format!("GET {path} HTTP/1.1\r\nhost: 127.0.0.1:{port}\r\n{auth}connection: close\r\n\r\n");
    s.write_all(req.as_bytes()).unwrap();
    let mut reply = String::new();
    s.read_to_string(&mut reply).unwrap();
    let status = reply.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let body = reply.split_once("\r\n\r\n").map(|(_, b)| b.to_string()).unwrap_or_default();
    (status, body)
}

/// How many leaves the key log of the control plane at `port` holds, by its newest checkpoint.
pub fn key_log_size(port: u16) -> u64 {
    let (code, body) = get(port, "/v1/key-log/checkpoint");
    assert_eq!(code, 200, "the key log's checkpoint: {body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_else(|e| panic!("{e}: {body}"));
    let note = v["checkpoint"].as_str().unwrap_or_else(|| panic!("no checkpoint: {body}"));
    note.lines().nth(1).and_then(|l| l.trim().parse().ok()).unwrap_or_else(|| panic!("a checkpoint's size: {note}"))
}

/// GET `path` on the control plane at `port`: its status.
pub fn status(port: u16, path: &str) -> u16 {
    let Ok(mut s) = std::net::TcpStream::connect(("127.0.0.1", port)) else { return 0 };
    let req = format!("GET {path} HTTP/1.1\r\nhost: 127.0.0.1:{port}\r\nconnection: close\r\n\r\n");
    s.write_all(req.as_bytes()).unwrap();
    let mut reply = String::new();
    let _ = s.read_to_string(&mut reply);
    reply.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0)
}

/// The deciding device's key and the signature the audit log keeps for request `id`'s chain-signed approval.
pub fn signed_decision(plane: &Machine, id: &str) -> (String, String) {
    let tail = String::from_utf8_lossy(&plane.control_cli(&["audit", "tail", "--limit", "200"]).stdout).into_owned();
    let line = tail
        .lines()
        .find(|l| l.contains(id) && l.contains("signature "))
        .unwrap_or_else(|| panic!("no signed approval of {id} in the audit log:\n{tail}"));
    let kid = line.split("by device ").nth(1).and_then(|r| r.split(',').next()).unwrap().trim().to_string();
    let sig = line.split("signature ").nth(1).and_then(|r| r.split([')', ' ']).next()).unwrap().trim().to_string();
    (kid, sig)
}

/// Typed-in passphrases are refused unless a test says so: these let a device's commands read `PASS` from the
/// environment.
pub const INSECURE: [(&str, &str); 2] =
    [("FLEETLAYER_DEVICE_PASSPHRASE", PASS), ("FLEETLAYER_TEST_INSECURE_PASSPHRASE", "1")];

/// A control plane with device chains and chain-signed approvals on, a key log, its own plane signer node, device A's
/// machine (a node sharing `echo`, which leaves a file when it runs) and device B (a home folder running the
/// command line). Each machine runs the binaries in its `bins`, which a test may change between stopping and starting
/// a service (an upgrade).
pub struct Fleet {
    pub plane: Machine,
    pub signer: Machine,
    pub a: Machine,
    pub b: Machine,
    pub port: u16,
    pub url: String,
    pub admin_token: String,
    pub config: std::path::PathBuf,
    pub ran_echo: std::path::PathBuf,
    /// The plane's ID when its operator set it up by hand; None for one set up from its owner's recovery kit.
    pub hand_id: Option<String>,
    pub root: tempfile::TempDir,
}

impl Drop for Fleet {
    fn drop(&mut self) {
        self.a.service("stop", "node");
        self.signer.service("stop", "node");
        self.plane.service("stop", "control");
    }
}

impl Fleet {
    /// The fleet, its services started and linked, on a plane its operator set up by hand (`fp_`) or, with `kit`, one
    /// set up from its owner's recovery kit (`fk_`), which waits for the owner's first `plane root init`.
    pub fn up(kit: bool, prefix: &str, bins: std::path::PathBuf) -> Fleet {
        let root = tempfile::Builder::new().prefix("flchain").tempdir().unwrap();
        let m = |name: &str| Machine::new(root.path(), name, prefix, bins.clone());
        let (plane, signer, a, b) = (m("plane"), m("signer"), m("a"), m("b"));
        let port = super::fleet::free_port();
        let admin_token = plane.home.join(".local/state/fleetlayer/control/admin-token").display().to_string();
        let config = plane.home.join(".config/fleetlayer/control.yaml");
        let ran_echo = a.home.join("ran-echo");
        // By hand, the operator makes the plane's keys on the signer's machine first, names its ID in control.yaml,
        // and gives it to its owner. A kit plane's signer waits for the owner (`id: first`).
        let hand_id = (!kit).then(|| {
            let recovery = signer.home.join("recovery.json");
            let made =
                signer.command("fleetlayer-plane-signer").args(["init", "--recovery-out"]).arg(&recovery).output();
            ok("plane-signer init", made.unwrap());
            let shown =
                ok("plane-signer show", signer.command("fleetlayer-plane-signer").arg("show").output().unwrap());
            shown.split_whitespace().find(|w| w.starts_with("fp_")).expect("a hand-made plane's ID").to_string()
        });
        plane.control(port);
        plane.write(".local/state/fleetlayer/control/key-log-key", &"l".repeat(64));
        let mut yaml = std::fs::read_to_string(&config).unwrap();
        yaml.push_str(&format!(
            "key_log_key_file: {}/.local/state/fleetlayer/control/key-log-key\n\
             plane_signer: {{ node: signer, plugin: plane-signer, id: {} }}\n\
             device_chains: true\nchain_approvals: true\n",
            plane.home.display(),
            hand_id.as_deref().unwrap_or("first")
        ));
        std::fs::write(&config, yaml).unwrap();
        let enrol = |name: &str| ok("node add", plane.control_cli(&["node", "add", name])).trim().to_string();
        let (signer_token, a_token) = (enrol("signer"), enrol("a"));
        signer.node(
            "signer",
            port,
            &signer_token,
            &format!(
                "plugins:\n  - name: plane-signer\n    command: fleetlayer-plane-signer\n    grants: [plane.sign]\n    config: {}\n",
                if kit { "{ await_init: true }" } else { "{}" }
            ),
        );
        a.node(
            "a",
            port,
            &a_token,
            &format!(
                "plugins: []\ncommands:\n  - name: echo\n    run: [/bin/sh, -c, 'printf ran >> {}']\n    who: [\"*@a\"]\n",
                ran_echo.display()
            ),
        );
        let f = Fleet {
            plane,
            signer,
            a,
            b,
            port,
            url: format!("http://127.0.0.1:{port}"),
            admin_token,
            config,
            ran_echo,
            hand_id,
            root,
        };
        f.start();
        f
    }

    /// Start the control plane and both nodes, and wait for them to link (and a hand-made plane's card, which it has
    /// as soon as its signer answers).
    pub fn start(&self) {
        self.plane.service("start", "control");
        self.signer.service("start", "node");
        self.a.service("start", "node");
        self.signer.wait_linked("the plane signer's node to link");
        self.a.wait_linked("device A's node to link");
        if self.hand_id.is_some() {
            super::fleet::wait_until("the plane's card", 30, || {
                status(self.port, "/.well-known/fleetlayer-plane") == 200
            });
        }
    }

    /// Stop the nodes and the control plane, keeping everything they keep.
    pub fn stop(&self) {
        self.a.service("stop", "node");
        self.signer.service("stop", "node");
        self.plane.service("stop", "control");
    }

    /// `fleetlayer <args>` on `m`, its passphrase from the environment.
    pub fn with(&self, m: &Machine, args: &[&str]) -> Output {
        m.command("fleetlayer").envs(INSECURE).args(args).output().unwrap()
    }

    /// Device A makes the fleet key with the operator's setup code and vouches for the key log: the plane ID it
    /// pinned, and what `root init` printed.
    pub fn root_init(&self) -> (String, String) {
        let (a, url) = (&self.a, self.url.as_str());
        let code = ok(
            "setup-code",
            a.fleetlayer(&["plane", "root", "setup-code", "--url", url, "--admin-token-file", &self.admin_token]),
        );
        let code = code.split_whitespace().find(|w| w.starts_with("frs_")).expect("a setup code").to_string();
        let kit_out = a.home.join("kit.txt");
        let init = a
            .command("fleetlayer")
            .envs(INSECURE)
            .env("FLEETLAYER_SETUP_CODE", &code)
            .args(["plane", "root", "init", "--url", url, "--kit-out", kit_out.to_str().unwrap()])
            .args(match &self.hand_id {
                Some(id) => vec!["--plane", id.as_str()],
                None => vec!["--self-hosted"],
            })
            .output()
            .unwrap();
        let made = ok("root init", init);
        let pins = std::fs::read_to_string(a.home.join(".config/fleetlayer/plane-roots.json")).unwrap();
        let pins: serde_json::Value = serde_json::from_str(&pins).unwrap();
        let plane_id = pins.as_object().and_then(|o| o.keys().next().cloned()).unwrap_or_default();
        ok("key-log", self.with(a, &["plane", "root", "key-log", "--url", url]));
        a.write(
            "signed.yaml",
            "version: 2\ndefault: allow\nask:\n  - { who: \"*\", can: run, to: \"command:*\", for: once }\n",
        );
        (plane_id, made)
    }

    /// Device A starts Ana's chain (its passphrase typed at the terminal).
    pub fn chain_start(&self) {
        let mut start = Tty::spawn(
            &self.a,
            &["plane", "chain", "start", "--url", &self.url, "--handle", "ana", "--name", "Ana"],
            &[],
        );
        start.expect("This device's passphrase: ");
        start.send(PASS);
        let (started, shown) = start.finish();
        assert!(started, "chain start:\n{shown}");
    }

    /// Device A signs the policy that asks before every run: whether it signed, and what it showed.
    pub fn sign(&self, extra: &[&str]) -> (bool, String) {
        let policy = self.a.home.join("signed.yaml");
        let mut args = vec!["plane", "root", "sign-policy", "--url", &self.url, "--policy", policy.to_str().unwrap()];
        args.extend_from_slice(extra);
        let mut t = Tty::spawn(&self.a, &args, &[]);
        // Typed ahead: read if it asks for the passphrase, ignored if it refuses first.
        t.send(PASS);
        t.finish()
    }

    /// `m`'s key log monitor checks the log with no witnesses and no admin token, as a hosted owner does: it reads the
    /// subjects with proofs signed by `m`'s device key, typing `passphrase` when asked. Whether it was clean, and what
    /// it said.
    pub fn check_as_device(&self, m: &Machine, passphrase: &str) -> (bool, String) {
        let args = ["plane", "root", "key-log", "check", "--url", &self.url, "--no-witnesses"];
        let mut t = Tty::spawn(m, &args, &[]);
        t.expect("This device's passphrase: ");
        t.send(passphrase);
        t.finish()
    }

    /// An unattended key log monitor on the signer's machine, which holds no admin key (sc-12369): it pins the fleet key
    /// by its ID and checks the log with a key-log token, which reads the subjects and nothing else. Whether it was
    /// clean, and what it said.
    pub fn check_with_key_log_token(&self, plane_id: &str) -> (bool, String) {
        let token = ok("token add", self.plane.control_cli(&["token", "add", "key-log-monitor", "--scope", "key-log"]));
        let token = token.trim();
        assert!(token.starts_with("flt_"), "{token}");
        assert_eq!(get_as(self.port, "/v1/key-log/subjects", Some(token)).0, 200);
        for path in ["/v1/fleet", "/v1/events", "/v1/approvals", "/v1/people", "/v1/policy/versions?tenant=default"] {
            let (code, body) = get_as(self.port, path, Some(token));
            assert!(matches!(code, 401 | 403), "a key-log token read {path}: {code} {body}");
        }
        let pins = std::fs::read_to_string(self.a.home.join(".config/fleetlayer/plane-roots.json")).unwrap();
        let pins: serde_json::Value = serde_json::from_str(&pins).unwrap();
        let fleet_key = pins[plane_id]["root"].as_str().expect("the fleet key's ID").to_string();
        let m = &self.signer;
        ok("root show", self.with(m, &["plane", "root", "show", "--url", &self.url, "--root", &fleet_key]));
        let file = m.home.join("key-log-token");
        std::fs::write(&file, token).unwrap();
        let args = ["plane", "root", "key-log", "check", "--url", &self.url, "--no-witnesses", "--token-file"];
        let out = self.with(m, &[&args[..], &[file.to_str().unwrap()]].concat());
        (out.status.success(), text(&out))
    }

    /// `m`'s key log monitor checks the log, with no witnesses.
    pub fn check(&self, m: &Machine) -> Output {
        m.fleetlayer(&[
            "plane",
            "root",
            "key-log",
            "check",
            "--url",
            &self.url,
            "--admin-token-file",
            &self.admin_token,
            "--no-witnesses",
        ])
    }

    /// Device B joins Ana's chain: A shows the code, B checks the request on its terminal, the numbers B shows are
    /// typed on A, and A's confirmation on B.
    pub fn add_device_b(&self) {
        let url = self.url.as_str();
        let mut a = Tty::spawn(&self.a, &["plane", "chain", "add-device", "--url", url], &[]);
        a.expect("This device's passphrase: ");
        a.send(PASS);
        let fleet_key = a.after("--root ");
        let join_code = a.after("type this code when it asks: ");
        let mut b = Tty::spawn(
            &self.b,
            &["plane", "chain", "join", "--url", url, "--root", &fleet_key, "--code", &join_code],
            &INSECURE,
        );
        b.expect("[y/N] ");
        b.send("y");
        a.expect("[y/N] ");
        a.send("y");
        let numbers = b.after("Type these numbers on your other device: ");
        a.expect("Type the three numbers the new device shows: ");
        a.send(&numbers);
        let confirmation = a.after("Type this on the new device: ");
        b.expect("Type the confirmation your other device shows");
        b.send(&confirmation);
        let (a_ok, a_shown) = a.finish();
        assert!(a_ok && a_shown.contains("to your chain"), "add-device:\n{a_shown}");
        let (b_ok, b_shown) = b.finish();
        assert!(b_ok, "join:\n{b_shown}");
    }

    /// Device A runs the command `name` that node `node` shares, its output piped.
    pub fn run(&self, node: &str, name: &str) -> std::process::Child {
        self.a
            .command("fleetlayer")
            .args(["run", &format!("{name}@{node}")])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    }

    /// Device B approves request `id` from Ana's chain with `passphrase`: whether it did, and what it showed.
    pub fn approve(&self, id: &str, passphrase: &str) -> (bool, String) {
        let mut t = Tty::spawn(&self.b, &["plane", "chain", "approve", "--url", &self.url, id], &[]);
        t.expect("This device's passphrase: ");
        t.send(passphrase);
        if passphrase == PASS {
            t.expect("Type yes to approve: ");
            t.send("yes");
        }
        t.finish()
    }
}
