//! What the CLI's end-to-end tests share.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The folder of the binaries this build made, once each of `bins` is there and no older than its sources.
/// `cargo test` rebuilds only the binary under test (`fleetlayer`), never the node, the control plane or a plugin,
/// and an old one fails in strange ways (an old node doesn't know a newer first line). `scripts/on-dev test` builds
/// them all first; this catches a run that didn't.
///
/// Checked once per test binary, then remembered: a test's cleanup (stopping the services it started, in a `Drop`)
/// calls this too, and a check that failed there while the test was already failing would turn the test's own message
/// into "panic in a destructor during cleanup".
pub fn bin_dir(bins: &[&str]) -> PathBuf {
    static CHECKED: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    CHECKED.get_or_init(|| check_bin_dir(bins)).clone()
}

fn check_bin_dir(bins: &[&str]) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_BIN_EXE_fleetlayer")).parent().unwrap().to_path_buf();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let shared =
        newest(&root.join("crates/fleetlayer-protocol/src")).max(newest(&root.join("crates/fleetlayer-plugin/src")));
    for b in bins {
        let path = dir.join(b);
        assert!(path.is_file(), "{b} isn't built next to fleetlayer: run `cargo build --workspace --bins` first");
        let own = [
            root.join("crates").join(b).join("src"),
            root.join("plugins").join(b.trim_start_matches("fleetlayer-")).join("src"),
        ];
        let src = own.iter().find(|p| p.is_dir()).unwrap_or_else(|| panic!("where are {b}'s sources?"));
        let built = std::fs::metadata(&path).and_then(|m| m.modified()).unwrap();
        assert!(
            built >= newest(src).max(shared),
            "{b} is older than its sources: run `cargo build --workspace --bins` first"
        );
    }
    dir
}

/// The newest change under `dir`, leaving out test-only files (`tests.rs`, `tests/`): cargo doesn't relink a binary
/// when only those change, so counting them would call a fresh binary old (after switching branches, say).
fn newest(dir: &Path) -> SystemTime {
    let mut t = SystemTime::UNIX_EPOCH;
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if matches!(p.file_name().and_then(|n| n.to_str()), Some("tests.rs" | "tests")) {
            continue;
        }
        let m = if p.is_dir() { newest(&p) } else { e.metadata().and_then(|m| m.modified()).unwrap_or(t) };
        t = t.max(m);
    }
    t
}
