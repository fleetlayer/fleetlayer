//! Putting a secret on another node end to end (sc-10117, docs/credentials.md): a control plane and two nodes, `alpha`
//! (with the plane) and `beta` (with a Claude Code session the test listens on). Alpha puts a secret on beta with
//! `fleetlayer secrets put`, the value on stdin: beta holds it as `secret://<name>`, `fleetlayer secrets run` there
//! fills it in and sets the variable chosen at put, the file chosen at put is written mode 0600, and beta's session is
//! told its name but never its value. Nothing under alpha's home (the sending node and the control plane, with its
//! database and log) holds the value. Then it's removed, and a put to a node that's offline is refused plainly.
//!
//! Run it alone with `scripts/on-dev test -p fleetlayer-cli --test secret_put -- --nocapture`.

#![cfg(unix)]

mod common;
#[path = "common/fleet.rs"]
mod fleet;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use fleet::{Machine, Stop, free_port, next_message, text, wait_until};

fn bin_dir() -> PathBuf {
    common::bin_dir(&["fleetlayer-control", "fleetlayer-node", "fleetlayer-claude-code"])
}

/// A value nobody would write by chance, long enough to be redacted.
const VALUE: &str = "putsecret-quokka-7d1f3e9a2b6c4058";

fn put(m: &Machine, args: &[&str]) -> std::process::Output {
    let mut c = m.command("fleetlayer");
    c.args(["secrets", "put"]).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().unwrap();
    child.stdin.take().unwrap().write_all(format!("{VALUE}\n").as_bytes()).unwrap();
    child.wait_with_output().unwrap()
}

/// Every file under `dir` whose bytes hold `needle`.
fn holding(dir: &Path, needle: &[u8]) -> Vec<PathBuf> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_symlink() {
            continue;
        }
        if p.is_dir() {
            out.extend(holding(&p, needle));
        } else if std::fs::read(&p).is_ok_and(|b| b.windows(needle.len()).any(|w| w == needle)) {
            out.push(p);
        }
    }
    out
}

#[test]
fn a_secret_put_on_another_node_reaches_only_that_node() {
    let root = tempfile::Builder::new().prefix("flput").tempdir().unwrap();
    let alpha = Machine::new(root.path(), "alpha", "put-", bin_dir());
    let beta = Machine::new(root.path(), "beta", "put-", bin_dir());
    let (port, ah) = (free_port(), alpha.home.display().to_string());

    alpha.write(".local/state/fleetlayer/control/admin-token", &"a".repeat(64));
    alpha.write(".local/state/fleetlayer/control/audit-key", &"k".repeat(64));
    alpha.write(
        ".config/fleetlayer/control.yaml",
        &format!(
            "db: {ah}/.local/state/fleetlayer/control/control.db\nlisten: 127.0.0.1:{port}\nhooks_listen: 127.0.0.1:{}\nadmin_token_file: {ah}/.local/state/fleetlayer/control/admin-token\naudit_key_file: {ah}/.local/state/fleetlayer/control/audit-key\n",
            free_port()
        ),
    );
    alpha.write("policy.yaml", "version: 2\ndefault: allow\nask: []\n");
    alpha.control_cli(&["acl", "apply", alpha.home.join("policy.yaml").to_str().unwrap()]);
    for m in [&alpha, &beta] {
        let name = m.instance.trim_start_matches("put-");
        let token = String::from_utf8(alpha.control_cli(&["node", "add", name]).stdout).unwrap();
        m.write(".config/fleetlayer/node-token", token.trim());
        let h = m.home.display().to_string();
        m.write(
            ".config/fleetlayer/node.yaml",
            &format!(
                "name: {name}\nskills: false\ncontrol:\n  url: \"ws://127.0.0.1:{port}/v1/link\"\n  token_file: {h}/.config/fleetlayer/node-token\nplugins:\n  - name: claude-code\n    command: fleetlayer-claude-code\n    config:\n      hooks: false\n"
            ),
        );
        std::fs::create_dir_all(m.home.join(".claude/sessions")).unwrap();
    }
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
    wait_until("beta's keys in the fleet", 60, || {
        alpha.fleet()["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|n| n["name"] == "beta" && n["pqPublicKey"].is_string())
    });
    let session = "11111111-2222-4333-8444-0000000000a1";
    let rx = beta.claude_session(session, "quokkatitle", &beta.home);
    wait_until("the control plane to list beta's session", 60, || {
        alpha.fleet()["sessions"].as_array().into_iter().flatten().any(|s| s["sessionId"] == session)
    });

    // Put from alpha, the value on stdin.
    let out =
        put(&alpha, &["openai", "--node", "beta", "--env", "QUOKKA_KEY", "--file", "app.key", "--session", session]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("secret://openai") && !text(&out).contains(VALUE), "{}", text(&out));

    // On beta: `secrets run` fills the reference in, and sets the variable chosen at put.
    let run = beta.fleetlayer(&["secrets", "run", "--no-masking", "--", "sh", "-c", "printf '%s|' \"$QUOKKA_KEY\""]);
    assert_eq!(String::from_utf8_lossy(&run.stdout), format!("{VALUE}|"), "{}", text(&run));
    let mut c = beta.command("fleetlayer");
    c.env("X", "secret://openai").args(["secrets", "run", "--no-masking", "--", "sh", "-c", "printf '%s' \"$X\""]);
    assert_eq!(String::from_utf8_lossy(&c.output().unwrap().stdout), VALUE);
    // Masked by default: the command's output is scrubbed of it.
    let masked = beta.fleetlayer(&["secrets", "run", "--", "sh", "-c", "printf '%s' \"$QUOKKA_KEY\""]);
    assert!(text(&masked).contains("[REDACTED secret://openai]"), "{}", text(&masked));
    let list = text(&beta.fleetlayer(&["secrets", "list"]));
    assert!(list.contains("secret://openai") && !list.contains(VALUE), "{list}");
    let file = beta.home.join(".local/share/fleetlayer/secret-files/app.key");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), VALUE);
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&file).unwrap().permissions()) & 0o777,
        0o600
    );
    // The session hears the name, never the value.
    let told = next_message(&rx);
    assert!(told.contains("secret://openai") && told.contains("$QUOKKA_KEY") && !told.contains(VALUE), "{told}");

    // Nothing on alpha's machine holds it: not the node that sealed it, not the plane's database or log.
    let found = holding(&alpha.home, VALUE.as_bytes());
    assert!(found.is_empty(), "the value is on alpha's machine: {found:?}");

    // A variable that changes how programs run is refused before anything is sealed.
    let out = put(&alpha, &["bad", "--node", "beta", "--env", "LD_PRELOAD"]);
    assert!(!out.status.success() && text(&out).contains("LD_PRELOAD"), "{}", text(&out));

    // Removed: gone from beta, file and all.
    let out = alpha.fleetlayer(&["secrets", "remove", "openai", "--node", "beta"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(!file.exists());
    let mut c = beta.command("fleetlayer");
    c.env("X", "secret://openai").args(["secrets", "run", "--", "true"]);
    let gone = c.output().unwrap();
    assert!(!gone.status.success() && text(&gone).contains("secret://openai"), "{}", text(&gone));

    // An offline node is refused plainly, and nothing waits to be sent.
    beta.service("stop", "node");
    stop.0.retain(|(m, _)| m.instance != beta.instance);
    wait_until("the control plane to see beta offline", 60, || {
        alpha.fleet()["nodes"].as_array().into_iter().flatten().any(|n| n["name"] == "beta" && n["online"] == false)
    });
    let out = put(&alpha, &["openai", "--node", "beta"]);
    assert!(
        !out.status.success() && text(&out).contains("beta is offline; try again when it's back"),
        "{}",
        text(&out)
    );
    let found = holding(&alpha.home, VALUE.as_bytes());
    assert!(found.is_empty(), "the value is on alpha's machine: {found:?}");
}
