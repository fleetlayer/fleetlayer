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

#[path = "common/chains.rs"]
mod chains;
mod common;
#[path = "common/fleet.rs"]
mod fleet;

use chains::{Fleet, PASS, Tty, new_request, ok, post, signed_decision, status_of, text};
use fleet::wait_until;
use std::path::PathBuf;

fn bin_dir() -> PathBuf {
    common::bin_dir(&["fleetlayer-control", "fleetlayer-node", "fleetlayer-plane-signer"])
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
    let f = Fleet::up(kit, if kit { "chain-kit-" } else { "chain-hand-" }, bin_dir());
    let (url, config, ran_echo) = (&f.url, &f.config, &f.ran_echo);
    let port = f.port;
    let (plane_id, made) = f.root_init();
    assert!(plane_id.starts_with(if kit { "fk_" } else { "fp_" }), "{plane_id}: {made}");
    if let Some(id) = &f.hand_id {
        assert_eq!(&plane_id, id);
    }
    f.chain_start();

    // The plane takes only a signed policy (chain approvals). sign-policy refuses until this device's monitor has checked
    // the key log, which it names, and --unlogged-root is refused on a plane that serves a log; after `key-log check`,
    // it signs the policy that asks before every run.
    let (signed, shown) = f.sign(&[]);
    assert!(!signed, "signed without the monitor:\n{shown}");
    assert!(shown.contains(&format!("key-log check --url {url} --witness")), "{shown}");
    assert!(!shown.contains("--unlogged-root"), "{shown}");
    let (signed, shown) = f.sign(&["--unlogged-root"]);
    assert!(!signed && shown.contains("only for a control plane that serves no key log"), "{shown}");
    if kit {
        // A hosted owner holds no admin token: the monitor reads the subjects as a fleet key admin's device (sc-12342).
        // A run that couldn't, its key unopened, leaves sign-policy refusing as before any check.
        let (clean, checked) = f.check_as_device(&f.a, "not the passphrase");
        assert!(!clean && checked.contains("couldn't check"), "{checked}");
        let (signed, shown) = f.sign(&[]);
        assert!(!signed && shown.contains("monitor hasn't checked"), "signed after an unchecked run:\n{shown}");
        let (clean, checked) = f.check_as_device(&f.a, PASS);
        assert!(clean, "key-log check as the device: {checked}");
        assert!(checked.contains("without witnesses"), "{checked}");
    } else {
        let check = f.check(&f.a);
        let checked = text(&check);
        assert!(check.status.success(), "key-log check: {checked}");
        assert!(checked.contains("without witnesses"), "{checked}");
        // An unattended monitor on a machine with no admin key reads with a key-log token, and nothing else.
        let (clean, checked) = f.check_with_key_log_token(&plane_id);
        assert!(clean, "key-log check with a key-log token: {checked}");
    }
    let (signed, shown) = f.sign(&[]);
    assert!(signed, "sign-policy after the monitor's check:\n{shown}");
    assert!(shown.contains("is its newest"), "{shown}");

    // Device B joins: A shows the code, B checks the request on its terminal, the numbers B shows are typed on A,
    // and A's confirmation on B.
    f.add_device_b();
    let chain = ok("chain show", f.with(&f.b, &["plane", "chain", "show", "--url", url]));
    assert_eq!(chain.matches(" cli ").count(), 2, "both devices on Ana's chain:\n{chain}");
    // Both devices' keys are sealed at the one fixed scrypt work factor, the joining device's too (sc-12326).
    for home in [&f.a.home, &f.b.home] {
        let devices = home.join(".config/fleetlayer/devices");
        let keys: Vec<_> = std::fs::read_dir(&devices).unwrap().map(|e| e.unwrap().path()).collect();
        assert_eq!(keys.len(), 1, "one key in {}", devices.display());
        let sealed = std::fs::read(&keys[0]).unwrap();
        let header = String::from_utf8_lossy(&sealed);
        let stanza = header.lines().find(|l| l.starts_with("-> scrypt ")).expect("an scrypt stanza");
        assert!(stanza.ends_with(" 18"), "{}: {stanza}", keys[0].display());
    }

    let run = |name: &str| f.run("a", name);
    let approve = |id: &str, passphrase: &str| f.approve(id, passphrase);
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
        .arg(config)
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
    assert_eq!(std::fs::read_to_string(ran_echo).unwrap(), "ran");

    // The approval was for one run: the next one asks again, and nothing runs meanwhile.
    let mut second = run("echo");
    let r2 = new_request(&f.plane, "command:echo@a", &known, &mut second);
    known.push(r2.id.clone());
    assert_eq!(std::fs::read_to_string(ran_echo).unwrap(), "ran", "a spent approval ran the command again");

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
    let mut t = Tty::spawn(&f.b, &["plane", "chain", "approve", "--url", url, &r2.id], &[]);
    t.expect("This device's passphrase: ");
    t.send(PASS);
    let (approved, shown) = t.finish();
    assert!(!approved && shown.contains(&format!("request {} is withdrawn already", r2.id)), "late approve:\n{shown}");
    assert_eq!(status_of(&f.plane, &r2.id), "withdrawn");
    let mut third = run("echo");
    let r3 = new_request(&f.plane, "command:echo@a", &known, &mut third);
    assert_eq!(r3.status, "pending");
    assert_eq!(std::fs::read_to_string(ran_echo).unwrap(), "ran", "a late approval ran the next run");
    let _ = third.kill();
    let _ = third.wait();
    assert_eq!(std::fs::read_to_string(ran_echo).unwrap(), "ran");
}
