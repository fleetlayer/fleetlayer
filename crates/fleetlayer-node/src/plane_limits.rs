//! Limits on what a control plane the node doesn't trust (`control.untrusted`, [`crate::hosted`]) can make it spend
//! (sc-10787): each catch-up ("since your last message", `link/catchup`) is a summary the person's own AI account
//! writes, so such a plane gets at most `summaries: {catchups_per_hour: …}` of them an hour (6 unless set; 0 for none).
//! A plane the node trusts asks as often as it likes.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use fleetlayer_protocol::rpc::RpcError;

use crate::Node;

/// Catch-ups an untrusted plane may ask for in an hour, unless node.yaml says otherwise.
pub const CATCHUPS_PER_HOUR: u32 = 6;

const HOUR_MS: i64 = 3600 * 1000;

static PER_HOUR: AtomicU32 = AtomicU32::new(CATCHUPS_PER_HOUR);
static TAKEN: Mutex<VecDeque<i64>> = Mutex::new(VecDeque::new());

/// From node.yaml as the node starts.
pub fn set_catchups_per_hour(n: Option<u32>) {
    PER_HOUR.store(n.unwrap_or(CATCHUPS_PER_HOUR), Ordering::Relaxed);
}

/// Whether one more fits in the hour before `now_ms`, given when the earlier ones were taken; taken if so.
fn take(taken: &mut VecDeque<i64>, now_ms: i64, per_hour: u32) -> bool {
    while taken.front().is_some_and(|t| now_ms - t >= HOUR_MS) {
        taken.pop_front();
    }
    if taken.len() >= per_hour as usize {
        return false;
    }
    taken.push_back(now_ms);
    true
}

/// Before a catch-up for the plane: refused past the hour's limit when the node doesn't trust its plane.
pub fn catchup(node: &Node) -> Result<(), RpcError> {
    if !crate::hosted::untrusted(node) {
        return Ok(());
    }
    let per_hour = PER_HOUR.load(Ordering::Relaxed);
    let now = jiff::Timestamp::now().as_millisecond();
    if take(&mut TAKEN.lock().unwrap_or_else(|p| p.into_inner()), now, per_hour) {
        return Ok(());
    }
    Err(crate::hosted::refuse(
        node,
        "more catch-ups than its hourly limit",
        &format!(
            "each one spends the person's AI usage, and summaries: {{catchups_per_hour: {per_hour}}} in node.yaml \
             allows that many an hour"
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_most_so_many_an_hour() {
        let mut t = VecDeque::new();
        for i in 0..6 {
            assert!(take(&mut t, i * 1000, 6), "{i}");
        }
        assert!(!take(&mut t, 10_000, 6), "the seventh in the hour");
        assert!(take(&mut t, HOUR_MS, 6), "the first one's hour is over");
        assert!(!take(&mut t, HOUR_MS + 1, 6));
        assert!(!take(&mut VecDeque::new(), 0, 0), "0: none");
    }

    #[test]
    fn a_trusted_plane_isnt_limited_and_an_untrusted_one_is_told_why() {
        let d = tempfile::tempdir().unwrap();
        let mut node = Node::for_test(d.path());
        for _ in 0..20 {
            catchup(&node).unwrap();
        }
        std::sync::Arc::get_mut(&mut node).unwrap().control = Some(crate::config::ControlConfig {
            url: "wss://acme.fleetlayer.cloud/v1/link".into(),
            token_file: "/t".into(),
            untrusted: None,
        });
        let e = (0..=CATCHUPS_PER_HOUR).find_map(|_| catchup(&node).err()).expect("refused within the limit + 1");
        assert!(e.message.contains("catchups_per_hour: 6"), "{}", e.message);
    }
}
