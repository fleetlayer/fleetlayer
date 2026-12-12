//! Each session's input line, read off its screen (`meta.input`: `empty`, `draft`, `suggestion` or `unknown`), so
//! whoever lists sessions can tell text someone typed and hasn't sent from the grey suggestion Claude Code draws on
//! an empty prompt, which reads the same in a plain-text screen. A close refuses over a draft (`act::no_draft`, read
//! fresh then); this keeps the list's view current, about every [`EVERY`].
//!
//! Only sessions whose input line the node reads (`act::reads_input`: Claude Code and Codex, through a session manager
//! that shows its screen). A session waiting on a prompt keeps its last reading: the dialog is drawn over the box, and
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
        read_session(node, &session, &peer).await;
    }
}

/// Read one session's input line through its session manager `peer`, and resolve what a say left there once it's gone.
pub async fn read_session(node: &Node, session: &crate::sessions::Session, peer: &fleetlayer_plugin::Peer) {
    // Not while a say or another act presses keys there: its text may be on its way in.
    let lock = node.registry.keys_lock(&session.session_id);
    let Ok(_keys) = lock.try_lock() else { return };
    let Ok(shown) = crate::act::screen(peer, session.manager_session_id(), true).await else { return };
    let harness = session.meta.harness.as_deref().unwrap_or("claude");
    let state = crate::act::input_state(&shown, harness).map_or(ext::InputState::Unknown, |(s, _)| s);
    node.registry.set_input(&session.session_id, state).await;
    resolve_left(node, session, state);
    claim_put_back(node, session, state, &shown);
    publish_says(node, &session.session_id).await;
}

/// What a say left in a session's box, once the box reads empty: someone sent it (the session took a person's turn
/// since, or queued it) or cleared it. Either way it's resolved, so the person's device stops showing it as held.
fn resolve_left(node: &Node, session: &crate::sessions::Session, state: ext::InputState) {
    if !matches!(state, ext::InputState::Empty | ext::InputState::Suggestion) {
        return;
    }
    let Some(l) = node.says.left(&session.session_id) else { return };
    let turned = session.meta.turn.as_ref().is_some_and(|t| t.cause == ext::TurnCause::Person && t.at > l.at);
    let start: String = l.text.lines().next().unwrap_or("").chars().filter(|c| !c.is_whitespace()).take(40).collect();
    let queued = !start.is_empty()
        && session
            .meta
            .queued
            .iter()
            .flatten()
            .any(|q| q.text.chars().filter(|c| !c.is_whitespace()).collect::<String>().contains(&start));
    node.says.resolve(&session.session_id, if turned || queued { "sent" } else { "gone" });
}

/// A message of a person's that Claude Code put back in an idle session's input line after the say went in (it queued
/// it, then the turn ended or someone's Esc came before it answered: sc-10445): held for them, so their device offers
/// Send anyway. Only when nothing else is kept for that box and the line holds exactly that message's text.
fn claim_put_back(node: &Node, session: &crate::sessions::Session, state: ext::InputState, shown: &str) {
    let idle = session.meta.status.is_some_and(ext::Status::is_idle) && session.meta.blocked_prompt().is_none();
    if state != ext::InputState::Draft || !idle || node.says.left(&session.session_id).is_some() {
        return;
    }
    if let Some(line) = crate::act::input_line(shown).filter(|l| !l.is_empty()) {
        crate::act::claim_restored(node, &session.session_id, &line, false);
    }
}

/// Put session `session_id`'s held and lately resolved messages on its meta (`leftSays`, `resolvedSays`).
pub async fn publish_says(node: &Node, session_id: &str) {
    let (left, resolved) = node.says.meta(session_id);
    node.registry.set_says(session_id, left, resolved).await;
}

/// The heartbeat's problem when the reader has stopped finishing rounds.
pub fn problem() -> Option<String> {
    let last = LAST_ROUND.load(Ordering::Relaxed);
    let late = jiff::Timestamp::now().as_second() - last;
    (last > 0 && late > STALE_AFTER)
        .then(|| format!("sessions' input lines haven't been read for {} minutes (input.rs)", late / 60))
}
