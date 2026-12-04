//! Each session's input line, read off its screen (`meta.input`: `empty`, `draft`, `suggestion` or `unknown`), so
//! whoever lists sessions can tell text someone typed and hasn't sent from the grey suggestion Claude Code draws on
//! an empty prompt, which reads the same in a plain-text screen. A close refuses over a draft (`act::no_draft`, read
//! fresh then); this keeps the list's view current, about every [`EVERY`].
//!
//! Only sessions whose input line the node reads (`act::reads_input`: Claude Code, through a session manager that
//! shows its screen). A session waiting on a prompt keeps its last reading: the dialog is drawn over the box, and
//! what was typed is still under it.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use fleetlayer_protocol::ext;

use crate::Node;

/// How often each session's input line is read.
pub const EVERY: Duration = Duration::from_secs(15);

/// When the last round finished (seconds since 1970), or when the node started: for the heartbeat's check.
static LAST_ROUND: AtomicI64 = AtomicI64::new(0);

/// A round this late means the reader stopped (each screen read gives up after 8 seconds).
const STALE_AFTER: i64 = 15 * 60;

/// Read every session's input line, round after round.
pub async fn run(node: Arc<Node>) {
    LAST_ROUND.store(jiff::Timestamp::now().as_second(), Ordering::Relaxed);
    loop {
        tokio::time::sleep(EVERY).await;
        round(&node).await;
        LAST_ROUND.store(jiff::Timestamp::now().as_second(), Ordering::Relaxed);
    }
}

/// One read of each session's input line.
pub async fn round(node: &Node) {
    for session in node.registry.all().await {
        let waiting = session.meta.status == Some(ext::Status::Blocked) || session.meta.blocked_prompt().is_some();
        if !session.running() || waiting {
            continue;
        }
        let Some(plugin) = session.manager.as_deref().and_then(|m| node.plugin(m)) else { continue };
        let keys = plugin.roles().await.session_manager.is_some_and(|r| r.keys);
        if !crate::act::reads_input(&session, keys) {
            continue;
        }
        let Some(peer) = plugin.peer().await else { continue };
        let Ok(shown) = crate::act::screen(&peer, session.manager_session_id(), true).await else { continue };
        let state = crate::act::input_state(&shown).map_or(ext::InputState::Unknown, |(s, _)| s);
        node.registry.set_input(&session.session_id, state).await;
    }
}

/// The heartbeat's problem when the reader has stopped finishing rounds.
pub fn problem() -> Option<String> {
    let last = LAST_ROUND.load(Ordering::Relaxed);
    let late = jiff::Timestamp::now().as_second() - last;
    (last > 0 && late > STALE_AFTER)
        .then(|| format!("sessions' input lines haven't been read for {} minutes (input.rs)", late / 60))
}
