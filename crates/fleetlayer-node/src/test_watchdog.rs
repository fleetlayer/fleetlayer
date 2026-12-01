//! For the node's tests only: a test that runs far longer than any should (a wait that never ends on a loaded machine)
//! fails the run with its name, instead of hanging it silently until the caller's timeout. The test harness names each
//! test's thread after the test; `watch` (called by `Node::for_test`) notes the current one, and its entry goes when
//! the thread ends. A watchdog thread aborts the run, naming every test over the limit.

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
