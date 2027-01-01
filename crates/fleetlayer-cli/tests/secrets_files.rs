//! `fleetlayer secrets run` with a value as a file (sc-9461): a hang-up or a TERM, as a closed tab or a restarted
//! session sends, reaches the command, and the run still removes the value's folder.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn wait_for(p: &Path) {
    let start = Instant::now();
    while !p.exists() {
        assert!(start.elapsed() < Duration::from_secs(20), "{} never appeared", p.display());
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_hang_up_or_term_reaches_the_command_and_the_value_file_goes() {
    for (signal, masking) in [("-HUP", true), ("-TERM", false), ("-HUP", false)] {
        let home = tempfile::tempdir().unwrap();
        let runtime = tempfile::tempdir().unwrap();
        let reg = home.path().join(".local/state/fleetlayer/secrets");
        std::fs::create_dir_all(&reg).unwrap();
        std::fs::write(
            reg.join("test.json"),
            r#"{"source":"test","updatedAt":"2027-01-02T00:00:00Z","secrets":[{"ref":"op://t/state/tfstate","value":"big state"}]}"#,
        )
        .unwrap();
        let seen = home.path().join("seen");
        let got = home.path().join("got");
        let script = format!(
            "trap 'echo yes > {got}; exit 3' HUP TERM; cat \"$V\" > {seen}; while :; do sleep 0.1; done",
            got = got.display(),
            seen = seen.display()
        );
        let mut args = vec!["secrets", "run"];
        if !masking {
            args.push("--no-masking");
        }
        args.extend(["--", "sh", "-c", &script]);
        let mut run = Command::new(env!("CARGO_BIN_EXE_fleetlayer"))
            .args(&args)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", home.path())
            .env("XDG_RUNTIME_DIR", runtime.path())
            .env("V", "file:op://t/state/tfstate")
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        wait_for(&seen);
        assert_eq!(std::fs::read_to_string(&seen).unwrap(), "big state", "the command read the value's file");
        assert_eq!(std::fs::read_dir(runtime.path()).unwrap().count(), 1, "one folder while it runs");
        let pid = run.id().to_string();
        assert!(Command::new("kill").args([signal, &pid]).status().unwrap().success());
        let status = run.wait().unwrap();
        assert_eq!(status.code(), Some(3), "{signal}: the run ends with the command's own exit");
        assert!(got.exists(), "{signal}: the command got the signal");
        assert_eq!(std::fs::read_dir(runtime.path()).unwrap().count(), 0, "{signal}: the value's folder is gone");
    }
}
