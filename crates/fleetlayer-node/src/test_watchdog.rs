//! For the node's tests only: a test that runs far longer than any should (a wait that never ends on a loaded machine)
//! fails the run with its name, instead of hanging it silently until the caller's timeout. The test harness names each
//! test's thread after the test; `watch` (called by `Node::for_test`, and first thing in every other async test: see
//! `every_async_test_is_watched`) notes the current one, and its entry goes when the thread ends. A watchdog thread
//! aborts the run, naming every test over the limit.

use std::collections::BTreeMap;
use std::sync::{Mutex, Once};
use std::time::{Duration, Instant};

/// Longer than any node test takes even on a loaded build server (the whole binary takes about 9 s);
/// `FLEETLAYER_TEST_WATCHDOG_SECS` sets another (the watchdog's own test).
fn limit() -> Duration {
    let secs = std::env::var("FLEETLAYER_TEST_WATCHDOG_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(120);
    Duration::from_secs(secs)
}

static RUNNING: Mutex<BTreeMap<String, Instant>> = Mutex::new(BTreeMap::new());
static START: Once = Once::new();

struct Running(String);

impl Drop for Running {
    fn drop(&mut self) {
        if let Ok(mut r) = RUNNING.lock() {
            r.remove(&self.0);
        }
    }
}

thread_local! {
    static THIS: std::cell::RefCell<Option<Running>> = const { std::cell::RefCell::new(None) };
}

/// Note the test on this thread (once; later calls from it do nothing) and start the watchdog.
pub fn watch() {
    let Some(name) = std::thread::current().name().map(str::to_string) else { return };
    if name == "main" {
        return;
    }
    THIS.with(|t| {
        let mut t = t.borrow_mut();
        if t.is_none() {
            RUNNING.lock().expect("running").entry(name.clone()).or_insert_with(Instant::now);
            *t = Some(Running(name));
        }
    });
    START.call_once(|| {
        std::thread::spawn(|| {
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let limit = limit();
                let over: Vec<String> = RUNNING
                    .lock()
                    .map(|r| {
                        r.iter()
                            .filter(|(_, at)| at.elapsed() > limit)
                            .map(|(n, at)| format!("{n} ({}s)", at.elapsed().as_secs()))
                            .collect()
                    })
                    .unwrap_or_default();
                if !over.is_empty() {
                    // Straight to the process's stderr: a thread started from a test inherits its output capture, which an
                    // abort would throw away with the message.
                    use std::io::Write;
                    let _ = writeln!(
                        std::io::stderr(),
                        "node tests still running after {}s, so they hang: {}",
                        limit.as_secs(),
                        over.join(", ")
                    );
                    std::process::abort();
                }
            }
        });
    });
}

/// A test that hangs, to see the watchdog name it: `FLEETLAYER_TEST_WATCHDOG_SECS=3 cargo test -p fleetlayer-node --bin
/// fleetlayer-node test_watchdog -- --ignored` aborts within seconds, saying "a_test_that_hangs_is_named".
#[test]
#[ignore = "hangs on purpose: run by hand to see the watchdog work"]
fn a_test_that_hangs_is_named() {
    watch();
    std::thread::sleep(Duration::from_secs(3600));
}

/// Every async test in the node's sources is watched: it builds a test node (`Node::for_test`, which calls `watch`) or
/// calls `watch` itself within its first lines, so a wait that never ends (sc-8390) names its test instead of hanging
/// the run.
#[test]
fn every_async_test_is_watched() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut unwatched = vec![];
    let mut dirs = vec![src.clone()];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                dirs.push(p);
                continue;
            }
            if p.extension().is_none_or(|x| x != "rs") {
                continue;
            }
            let text = std::fs::read_to_string(&p).unwrap();
            let lines: Vec<&str> = text.lines().collect();
            for (i, l) in lines.iter().enumerate() {
                if !l.trim_start().starts_with("#[tokio::test") {
                    continue;
                }
                let body = lines[i..(i + 12).min(lines.len())].join("\n");
                if !body.contains("watch()") && !body.contains("for_test") {
                    let name = lines[i..].iter().find(|l| l.contains("fn ")).copied().unwrap_or("?").trim();
                    unwatched.push(format!("{}:{} {name}", p.strip_prefix(&src).unwrap().display(), i + 1));
                }
            }
        }
    }
    assert!(
        unwatched.is_empty(),
        "start these with crate::test_watchdog::watch() (or build Node::for_test):\n{}",
        unwatched.join("\n")
    );
}
