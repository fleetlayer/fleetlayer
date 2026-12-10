//! Device chains end to end (sc-12187): a real control plane with device chains and chain-signed approvals on, its
//! own plane signer node, and two command-line devices that are nothing but home folders running the real
//! `fleetlayer`. It walks the same path on both kinds of control plane: one its operator set up by hand (`fp_`) and one
//! set up from its owner's recovery kit (`fk_`, as every hosted one is).
//!
//! The person makes the fleet key on device A and vouches for the key log. The plane takes only a signed policy, and
//! `sign-policy` refuses until this device's key log monitor has checked the log (`--unlogged-root` too), then signs.
//! The person starts their chain, adds device B (code, numbers and confirmation typed across two terminals, as a
//! person would), and B approves a shared command's run. The refusals are the real ones: the operator's own command
//! line, a wrong passphrase, an approval spent by its run, a decision replayed from the audit log (on its own
//! request and on another), and an approval given after its run gave up (sc-12208).
//!
//! The commands that read the person's terminal (`/dev/tty`, never stdin: `approve`, `add-device`, `join`,
//! `sign-policy`) run in a pseudo-terminal. Nothing here sleeps for timing or retries a command: every wait is for
//! something the test can see (a request listed, a run ending, a line on a terminal), with a deadline.
//!
//! The other programs come from the same build: `cargo build --workspace --bins` before the tests (CI does).

#![cfg(unix)]

mod common;
#[path = "common/fleet.rs"]
mod fleet;

use fleet::{Machine, wait_until};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::Output;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

const PASS: &str = "correct horse battery staple";

fn bin_dir() -> PathBuf {
    common::bin_dir(&["fleetlayer-control", "fleetlayer-node", "fleetlayer-plane-signer"])
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

fn ok(what: &str, o: Output) -> String {
    let t = text(&o);
    assert!(o.status.success(), "{what}: {t}");
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// A command on a terminal of its own, which the test reads and types into.
struct Tty {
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
    fn spawn(m: &Machine, args: &[&str], env: &[(&str, &str)]) -> Tty {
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
    fn expect(&mut self, what: &str) -> String {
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
    fn after(&mut self, what: &str) -> String {
        self.expect(what);
        self.expect("\n").trim().to_string()
    }

    fn send(&mut self, line: &str) {
        write!(self.writer, "{line}\r").unwrap();
        self.writer.flush().unwrap();
    }

    /// Wait for it to end: whether it succeeded, and everything its terminal showed.
    fn finish(mut self) -> (bool, String) {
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
struct Request {
    id: String,
    status: String,
    target: String,
}

fn requests(plane: &Machine) -> Vec<Request> {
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
fn new_request(plane: &Machine, target: &str, known: &[String], run: &mut std::process::Child) -> Request {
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

fn status_of(plane: &Machine, id: &str) -> String {
    requests(plane).into_iter().find(|r| r.id == id).map(|r| r.status).unwrap_or_default()
}

/// POST `body` to `path` on the control plane at `port` with `headers`, over plain HTTP: its status and body.
fn post(port: u16, path: &str, headers: &[(&str, &str)], body: &str) -> (u16, String) {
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

/// GET `path` on the control plane at `port`: its status.
fn status(port: u16, path: &str) -> u16 {
    let Ok(mut s) = std::net::TcpStream::connect(("127.0.0.1", port)) else { return 0 };
    let req = format!("GET {path} HTTP/1.1\r\nhost: 127.0.0.1:{port}\r\nconnection: close\r\n\r\n");
    s.write_all(req.as_bytes()).unwrap();
    let mut reply = String::new();
    let _ = s.read_to_string(&mut reply);
    reply.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0)
}

/// The deciding device's key and the signature the audit log keeps for request `id`'s chain-signed approval.
fn signed_decision(plane: &Machine, id: &str) -> (String, String) {
    let tail = String::from_utf8_lossy(&plane.control_cli(&["audit", "tail", "--limit", "200"]).stdout).into_owned();
    let line = tail
        .lines()
        .find(|l| l.contains(id) && l.contains("signature "))
        .unwrap_or_else(|| panic!("no signed approval of {id} in the audit log:\n{tail}"));
    let kid = line.split("by device ").nth(1).and_then(|r| r.split(',').next()).unwrap().trim().to_string();
    let sig = line.split("signature ").nth(1).and_then(|r| r.split([')', ' ']).next()).unwrap().trim().to_string();
    (kid, sig)
}

struct Fleet {
    _root: tempfile::TempDir,
    plane: Machine,
    signer: Machine,
    a: Machine,
    b: Machine,
}

impl Drop for Fleet {
    fn drop(&mut self) {
        self.a.service("stop", "node");
        self.signer.service("stop", "node");
        self.plane.service("stop", "control");
    }
}

/// A control plane its operator set up by hand (`fp_`): the signer made its keys at the operator's command.
#[test]
fn on_a_plane_set_up_by_hand() {
    walk(false);
}

/// A control plane set up from its owner's recovery kit (`fk_`), as every hosted one is: the signer waits for the
/// owner's first `plane root init`.
#[test]
fn on_a_plane_set_up_from_a_recovery_kit() {
    walk(true);
}

/// The whole walk, on a plane of either kind.
fn walk(kit: bool) {
    let root = tempfile::Builder::new().prefix("flchain").tempdir().unwrap();
    let prefix = if kit { "chain-kit-" } else { "chain-hand-" };
    let m = |name: &str| Machine::new(root.path(), name, prefix, bin_dir());
    let f = Fleet { plane: m("plane"), signer: m("signer"), a: m("a"), b: m("b"), _root: root };
    let port = common::free_port();
    let url = format!("http://127.0.0.1:{port}");
    let admin_token = f.plane.home.join(".local/state/fleetlayer/control/admin-token");
    let admin_token = admin_token.to_str().unwrap();

    // By hand, the operator makes the plane's keys on the signer's machine first, names its ID in
    // control.yaml, and gives it to its owner. A kit plane's signer waits for the owner (`id: first`).
    let hand_id = (!kit).then(|| {
        let recovery = f.signer.home.join("recovery.json");
        let made = f
            .signer
            .command("fleetlayer-plane-signer")
            .args(["init", "--recovery-out"])
            .arg(&recovery)
            .output()
            .unwrap();
        ok("plane-signer init", made);
        let shown = ok("plane-signer show", f.signer.command("fleetlayer-plane-signer").arg("show").output().unwrap());
        shown.split_whitespace().find(|w| w.starts_with("fp_")).expect("a hand-made plane's ID").to_string()
    });
    // The control plane: chains and chain-signed approvals on, a key log, and its signer node.
    f.plane.control(port);
    f.plane.write(".local/state/fleetlayer/control/key-log-key", &"l".repeat(64));
    let config = f.plane.home.join(".config/fleetlayer/control.yaml");
    let mut yaml = std::fs::read_to_string(&config).unwrap();
    yaml.push_str(&format!(
        "key_log_key_file: {}/.local/state/fleetlayer/control/key-log-key\n\
         plane_signer: {{ node: signer, plugin: plane-signer, id: {} }}\n\
         device_chains: true\nchain_approvals: true\n",
        f.plane.home.display(),
        hand_id.as_deref().unwrap_or("first")
    ));
    std::fs::write(&config, yaml).unwrap();
    let enrol = |name: &str| ok("node add", f.plane.control_cli(&["node", "add", name])).trim().to_string();
    let (signer_token, a_token) = (enrol("signer"), enrol("a"));
    f.signer.node(
        "signer",
        port,
        &signer_token,
        &format!(
            "plugins:\n  - name: plane-signer\n    command: fleetlayer-plane-signer\n    grants: [plane.sign]\n    config: {}\n",
            if kit { "{ await_init: true }" } else { "{}" }
        ),
    );
    // Device A's machine also runs a node sharing a command, which leaves a file when it runs.
    let ran_echo = f.a.home.join("ran-echo");
    f.a.node(
        "a",
        port,
        &a_token,
        &format!(
            "plugins: []\ncommands:\n  - name: echo\n    run: [/bin/sh, -c, 'printf ran >> {}']\n    who: [\"*@a\"]\n",
            ran_echo.display()
        ),
    );
    f.plane.service("start", "control");
    f.signer.service("start", "node");
    f.a.service("start", "node");
    f.signer.wait_linked("the plane signer's node to link");
    f.a.wait_linked("device A's node to link");
    if !kit {
        // A plane set up by hand has its card as soon as its signer answers.
        wait_until("the plane's card", 30, || status(port, "/.well-known/fleetlayer-plane") == 200);
    }

    // Device A makes the fleet key with the operator's setup code, vouches for the key log, and starts its chain.
    let insecure = [("FLEETLAYER_DEVICE_PASSPHRASE", PASS), ("FLEETLAYER_TEST_INSECURE_PASSPHRASE", "1")];
    let with = |m: &Machine, args: &[&str]| m.command("fleetlayer").envs(insecure).args(args).output().unwrap();
    let code = ok(
        "setup-code",
        f.a.fleetlayer(&["plane", "root", "setup-code", "--url", &url, "--admin-token-file", admin_token]),
    );
    let code = code.split_whitespace().find(|w| w.starts_with("frs_")).expect("a setup code").to_string();
    let kit_out = f.a.home.join("kit.txt");
    let init =
        f.a.command("fleetlayer")
            .envs(insecure)
            .env("FLEETLAYER_SETUP_CODE", &code)
            .args(["plane", "root", "init", "--url", &url, "--kit-out", kit_out.to_str().unwrap()])
            .args(match &hand_id {
                Some(id) => vec!["--plane", id.as_str()],
                None => vec!["--self-hosted"],
            })
            .output()
            .unwrap();
    let made = ok("root init", init);
    // The ID device A pinned: the kind of plane shows in it.
    let pins = std::fs::read_to_string(f.a.home.join(".config/fleetlayer/plane-roots.json")).unwrap();
    let pins: serde_json::Value = serde_json::from_str(&pins).unwrap();
    let plane_id = pins.as_object().and_then(|o| o.keys().next().cloned()).unwrap_or_default();
    assert!(plane_id.starts_with(if kit { "fk_" } else { "fp_" }), "{plane_id}: {made}");
    if let Some(id) = &hand_id {
        assert_eq!(&plane_id, id);
    }
    ok("key-log", with(&f.a, &["plane", "root", "key-log", "--url", &url]));
    // Starting a chain and adding a device put a key that decides on it: they ask for the passphrase at the terminal.
    let mut start =
        Tty::spawn(&f.a, &["plane", "chain", "start", "--url", &url, "--handle", "ana", "--name", "Ana"], &[]);
    start.expect("This device's passphrase: ");
    start.send(PASS);
    let (started, shown) = start.finish();
    assert!(started, "chain start:\n{shown}");

    // The plane takes only a signed policy (chain approvals). sign-policy refuses until this device's monitor has checked
    // the key log, which it names, and --unlogged-root is refused on a plane that serves a log; after `key-log check`,
    // it signs the policy that asks before every run.
    f.a.write(
        "signed.yaml",
        "version: 2\ndefault: allow\nask:\n  - { who: \"*\", can: run, to: \"command:*\", for: once }\n",
    );
    let policy = f.a.home.join("signed.yaml");
    let sign = |extra: &[&str]| {
        let mut args = vec!["plane", "root", "sign-policy", "--url", &url, "--policy", policy.to_str().unwrap()];
        args.extend_from_slice(extra);
        let mut t = Tty::spawn(&f.a, &args, &[]);
        // Typed ahead: read if it asks for the passphrase, ignored if it refuses first.
        t.send(PASS);
        t.finish()
    };
    let (signed, shown) = sign(&[]);
    assert!(!signed, "signed without the monitor:\n{shown}");
    assert!(shown.contains(&format!("key-log check --url {url} --admin-token-file <file> --witness")), "{shown}");
    assert!(!shown.contains("--unlogged-root"), "{shown}");
    let (signed, shown) = sign(&["--unlogged-root"]);
    assert!(!signed && shown.contains("only for a control plane that serves no key log"), "{shown}");
    let check = f.a.fleetlayer(&[
        "plane",
        "root",
        "key-log",
        "check",
        "--url",
        &url,
        "--admin-token-file",
        admin_token,
        "--no-witnesses",
    ]);
    let checked = text(&check);
    assert!(check.status.success(), "key-log check: {checked}");
    assert!(checked.contains("without witnesses"), "{checked}");
    let (signed, shown) = sign(&[]);
    assert!(signed, "sign-policy after the monitor's check:\n{shown}");
    assert!(shown.contains("is its newest"), "{shown}");

    // Device B joins: A shows the code, B checks the request on its terminal, the numbers B shows are typed on A,
    // and A's confirmation on B.
    let mut a = Tty::spawn(&f.a, &["plane", "chain", "add-device", "--url", &url], &[]);
    a.expect("This device's passphrase: ");
    a.send(PASS);
    let fleet_key = a.after("--root ");
    let join_code = a.after("type this code when it asks: ");
    let mut b = Tty::spawn(
        &f.b,
        &["plane", "chain", "join", "--url", &url, "--root", &fleet_key, "--code", &join_code],
        &insecure,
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
    let chain = ok("chain show", with(&f.b, &["plane", "chain", "show", "--url", &url]));
    assert_eq!(chain.matches(" cli ").count(), 2, "both devices on Ana's chain:\n{chain}");

    let run = |name: &str| {
        f.a.command("fleetlayer")
            .args(["run", &format!("{name}@a")])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    };
    let approve = |id: &str, passphrase: &str| {
        let mut t = Tty::spawn(&f.b, &["plane", "chain", "approve", "--url", &url, id], &[]);
        t.expect("This device's passphrase: ");
        t.send(passphrase);
        if passphrase == PASS {
            t.expect("Type yes to approve: ");
            t.send("yes");
        }
        t.finish()
    };
    let mut known: Vec<String> = vec![];

    // A run asks. The operator's command line can't approve it, nor can a wrong passphrase: it still waits.
    let mut first = run("echo");
    let r1 = new_request(&f.plane, "command:echo@a", &known, &mut first);
    known.push(r1.id.clone());
    assert_eq!(r1.status, "pending");
    let out = f
        .plane
        .command("fleetlayer-control")
        .arg("--config")
        .arg(&config)
        .args(["approvals", "approve", &r1.id])
        .output()
        .unwrap();
    assert!(!out.status.success(), "the operator approved on a chain-approvals plane: {}", text(&out));
    assert!(
        text(&out)
            .contains(&format!("request {} is approved only from a device on the deciding person's own chain", r1.id)),
        "the operator's approve failed for another reason: {}",
        text(&out)
    );
    let (approved, shown) = approve(&r1.id, "not the passphrase");
    assert!(!approved, "a wrong passphrase approved:\n{shown}");
    assert_eq!(status_of(&f.plane, &r1.id), "pending", "{shown}");
    assert!(!ran_echo.exists());

    // B approves with its passphrase, and the run goes ahead.
    let (approved, shown) = approve(&r1.id, PASS);
    assert!(approved && shown.contains(&format!("Approved {}", r1.id)), "{shown}");
    let out = first.wait_with_output().unwrap();
    assert!(out.status.success(), "the approved run: {}", text(&out));
    assert_eq!(std::fs::read_to_string(&ran_echo).unwrap(), "ran");

    // The approval was for one run: the next one asks again, and nothing runs meanwhile.
    let mut second = run("echo");
    let r2 = new_request(&f.plane, "command:echo@a", &known, &mut second);
    known.push(r2.id.clone());
    assert_eq!(std::fs::read_to_string(&ran_echo).unwrap(), "ran", "a spent approval ran the command again");

    // B's signed decision, replayed from the audit log: refused on its own request (decided) and on the new one
    // (it signs another request).
    let (kid, sig) = signed_decision(&f.plane, &r1.id);
    let headers = [("fleetlayer-chain-key", kid.as_str()), ("fleetlayer-chain-signature", sig.as_str())];
    let (status, body) = post(port, &format!("/v1/approvals/{}", r1.id), &headers, r#"{"approve":true}"#);
    assert_eq!(status, 404, "replayed on its own request: {body}");
    let (status, body) = post(port, &format!("/v1/approvals/{}", r2.id), &headers, r#"{"approve":true}"#);
    assert_eq!(status, 403, "replayed on another request: {body}");
    assert!(body.contains("doesn't match request"), "replayed on another request, refused for another reason: {body}");
    assert_eq!(status_of(&f.plane, &r2.id), "pending");

    // The run gives up (sc-12208): its request is withdrawn, so B's approval, given late, grants nothing, and the
    // next identical run asks afresh instead of running on it.
    let _ = second.kill();
    let _ = second.wait();
    wait_until("the given-up run's request withdrawn", 30, || status_of(&f.plane, &r2.id) == "withdrawn");
    let mut t = Tty::spawn(&f.b, &["plane", "chain", "approve", "--url", &url, &r2.id], &[]);
    t.expect("This device's passphrase: ");
    t.send(PASS);
    let (approved, shown) = t.finish();
    assert!(!approved && shown.contains(&format!("request {} is withdrawn already", r2.id)), "late approve:\n{shown}");
    assert_eq!(status_of(&f.plane, &r2.id), "withdrawn");
    let mut third = run("echo");
    let r3 = new_request(&f.plane, "command:echo@a", &known, &mut third);
    assert_eq!(r3.status, "pending");
    assert_eq!(std::fs::read_to_string(&ran_echo).unwrap(), "ran", "a late approval ran the next run");
    let _ = third.kill();
    let _ = third.wait();
    assert_eq!(std::fs::read_to_string(&ran_echo).unwrap(), "ran");
}
