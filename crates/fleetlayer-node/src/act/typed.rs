//! A message typed into a session's terminal, only where it can't land in its person's own text (sc-12874).
//!
//! A session with no messaging channel gets a message typed into its input box. Typed blind, the Enter after it also
//! sent whatever its person was halfway through writing there (14 Dec 2026: a status nudge typed into an Antigravity
//! CLI session sent its person's half-written message with the nudge stuck on). So a message goes in the way a
//! person's say does ([`type_in`]): only into a box the node can read, only when that box reads empty with no menu or
//! prompt over it, and Enter only once the box reads back exactly the message. Text of ours that doesn't is taken back
//! out. What can't go in now is held (`hold.rs`) and typed once the box reads empty again ([`release_drafts`]).

use std::time::Duration;

use fleetlayer_protocol::ext::{self, Delivered, Via};
use fleetlayer_protocol::rpc::{RpcError, code};
use serde_json::json;

use super::*;
use crate::Node;
use crate::sessions::Session;

/// The harnesses whose input box the node reads, so a message can be typed there: Claude Code's, and the Antigravity
/// CLI's, drawn the same way (a mark between two rules, `❯` or `>`).
pub(crate) fn reads_box(harness: &str) -> bool {
    matches!(harness, "claude" | "agy")
}

/// The data key on a `HELD` answer from typing that says the message waits for its session's input box: the reason
/// it couldn't go in now (`typing`, `menu`, `prompt`, `working`...).
pub(crate) const WAITS_FOR_BOX: &str = "waitsForBox";

/// Type message `text` into `session` through its session manager `peer`, which reads screens and presses keys.
/// Delivered once Enter went after the box read back exactly the message. A message that couldn't go in, with nothing
/// of it left in the box, answers `HELD` with [`WAITS_FOR_BOX`]: the caller holds it. One whose text may still be in
/// the box, or whose Enter may have landed, answers that it may have arrived, so it's never typed twice.
pub(crate) async fn type_message(
    node: &Node,
    peer: &fleetlayer_plugin::Peer,
    session: &Session,
    text: &str,
    within: Duration,
) -> Result<Delivered, RpcError> {
    let harness = session.meta.harness.as_deref().unwrap_or("claude");
    let name = session.name();
    if !reads_box(harness) {
        return Err(RpcError::not_here(format!(
            "{name} runs {harness}, whose input box Fleetlayer can't read, so messages aren't typed into its terminal \
             (they could land in text its person is writing): it needs its harness plugin's channel"
        )));
    }
    let _keys = match hold_keys(node, &session.session_id, &name).await {
        Ok(g) => g,
        Err(e) => return Err(waits("keys", e)),
    };
    // A session whose state the node doesn't know (no harness plugin reports it) is typed into as an idle one: its box
    // still has to read empty, with no menu or prompt over it.
    let mut s = session.clone();
    if s.meta.status.is_none() {
        s.meta.status = Some(ext::Status::Idle);
    }
    let queues = s.capabilities().say.is_some_and(|c| c.while_working == ext::WhileWorking::Queue);
    let progress = Progress::default();
    let deadline = std::time::Instant::now() + within.min(ACT_DEADLINE);
    let r = type_in(node, peer, &s, text, queues, deadline, None, &progress, None, &[]).await;
    answer_typed(r, progress.get())
}

/// What a typed message's try answers, by how far it got.
fn answer_typed(r: Result<(), RpcError>, typed: Typed) -> Result<Delivered, RpcError> {
    let e = match r {
        Ok(()) => return Ok(Delivered { via: Via::Typed }),
        Err(e) => e,
    };
    let reason = e.data.as_ref().and_then(|d| d["reason"].as_str()).unwrap_or("screen").to_string();
    match typed {
        // Out of time (the sender stops waiting), or a harness that takes one line only: not held for later.
        Typed::Nothing | Typed::TakenBack if reason == "deadline" || reason == "harness" => Err(e),
        Typed::Nothing | Typed::TakenBack => Err(waits(&reason, e)),
        // Its text may still be in the box, or Enter went: never typed again.
        Typed::InBox | Typed::EnterSent => Err(crate::deliver::may_arrive(e)),
    }
}

/// `e` as the `HELD` answer of a message that waits for the session's input box.
fn waits(reason: &str, e: RpcError) -> RpcError {
    RpcError { code: code::HELD, message: e.message, data: Some(json!({ WAITS_FOR_BOX: reason })) }
}

/// Whether `e` is [`type_message`]'s answer for a message that waits for the input box, and why.
pub(crate) fn waits_for_box(e: &RpcError) -> Option<&str> {
    (e.code == code::HELD).then(|| e.data.as_ref()?.get(WAITS_FOR_BOX)?.as_str()).flatten()
}

/// How often the node reads the input boxes of the sessions it holds typed messages for.
const BOX_EVERY: Duration = Duration::from_secs(3);

/// For as long as the node runs: every few seconds, each session with messages held for its input box whose box reads
/// empty now (no menu or prompt over it, and idle unless it queues what's typed while it works) is handed them, oldest
/// first. One that went away is released too: the release says its messages were dropped once it's sure.
pub async fn release_drafts(node: std::sync::Arc<Node>) {
    loop {
        tokio::time::sleep(BOX_EVERY).await;
        for id in node.holds.waiting_for_box().await {
            if box_free(&node, &id).await && node.holds.box_free(&id).await {
                tracing::info!(session = %id, "its input box is empty again: typing the messages held for it");
                tokio::spawn(crate::deliver::release_supervised(node.clone(), id));
            }
        }
    }
}

/// Whether session `id`'s input box can take a typed message now. A session the node doesn't list counts as free: its
/// release waits for it, and says what became of its messages.
async fn box_free(node: &Node, id: &str) -> bool {
    let Some(s) = node.registry.get(id).await else { return true };
    if s.meta.status == Some(ext::Status::Blocked) || s.meta.blocked_prompt().is_some() {
        return false;
    }
    let queues = s.capabilities().say.is_some_and(|c| c.while_working == ext::WhileWorking::Queue);
    if s.meta.status == Some(ext::Status::Working) && !queues {
        return false;
    }
    let Some(peer) = s.manager.as_deref().and_then(|m| node.plugin(m)) else { return false };
    let Some(peer) = peer.peer().await else { return false };
    let Ok(shown) = screen(&peer, s.manager_session_id(), true).await else { return false };
    box_reads_empty(&shown)
}

/// Whether a screen shows an empty input box (a grey suggestion counts as empty) and no menu.
fn box_reads_empty(shown: &str) -> bool {
    !menu_showing(shown) && input_line(shown).is_some_and(|l| l.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    // The Antigravity CLI 1.5.30's screen as `herdr agent read --format ansi` gave it (14 Dec 2026), its rules
    // shortened: an empty box, the person's draft in it, and a message of two paragraphs pasted in.
    const RULE: &str = "\x1b[0m\x1b[38;5;8m────────────────────────────────────────\x1b[0m";
    fn agy(box_rows: &[&str]) -> String {
        let mut s = String::from("  mango\r\n\r\n");
        s.push_str(RULE);
        s.push_str("\r\n");
        for r in box_rows {
            s.push_str(r);
            s.push_str("\r\n");
        }
        s.push_str(RULE);
        s.push_str(
            "\r\n\x1b[0m\x1b[38;5;8m? for shortcuts      \x1b[0m\x1b[38;5;3mauto\x1b[0m\x1b[2m · Gemini · high\x1b[0m",
        );
        s
    }

    #[test]
    fn the_antigravity_clis_input_box_reads_like_claude_codes() {
        let empty = agy(&["\x1b[0m\x1b[38;5;12m>\x1b[0m"]);
        assert_eq!(input_line(&empty).as_deref(), Some(""));
        assert!(box_reads_empty(&empty));
        assert_eq!(act_input_state(&empty), Some(ext::InputState::Empty));

        let draft = agy(&["\x1b[0m\x1b[38;5;12m> \x1b[0mhello my draft"]);
        assert_eq!(input_line(&draft).as_deref(), Some("hello my draft"));
        assert!(!box_reads_empty(&draft), "the person's text is never typed after");
        assert_eq!(act_input_state(&draft), Some(ext::InputState::Draft));

        let pasted =
            agy(&["\x1b[0m\x1b[38;5;12m> \x1b[0mMessage from tester via Fleetlayer:", "", "  say only the word plum"]);
        let line = input_line(&pasted).unwrap();
        assert!(reads_as(&line, "Message from tester via Fleetlayer:\n\nsay only the word plum"), "{line:?}");
        assert!(!reads_as(&line, "Message from tester via Fleetlayer:\n\nsay only the word plum and more"));
    }

    fn act_input_state(screen: &str) -> Option<ext::InputState> {
        input_state(screen, "agy").map(|(s, _)| s)
    }

    #[test]
    fn only_a_box_the_node_reads_is_typed_into() {
        assert!(reads_box("claude") && reads_box("agy"));
        for h in ["codex", "pi", "opencode", "gemini", "cursor", "x"] {
            assert!(!reads_box(h), "{h}");
        }
    }

    #[test]
    fn a_try_that_left_nothing_waits_and_one_that_may_have_landed_never_goes_again() {
        let busy = |reason: &str| why(reason, RpcError::new(code::BUSY, format!("{reason} happened")));
        // Someone's text in the box, a menu, a prompt, a screen that couldn't be read: held for the box.
        for reason in ["typing", "menu", "prompt", "working", "state_unknown"] {
            let e = answer_typed(Err(busy(reason)), Typed::Nothing).unwrap_err();
            assert_eq!(waits_for_box(&e), Some(reason));
        }
        let unread = answer_typed(Err(RpcError::internal("no screen")), Typed::Nothing).unwrap_err();
        assert_eq!(waits_for_box(&unread), Some("screen"), "a box it couldn't read is never typed into");
        // Ours went in, read back wrong (someone typed in the same moment) and came back out: held.
        let back = answer_typed(Err(busy("typing")), Typed::TakenBack).unwrap_err();
        assert_eq!(waits_for_box(&back), Some("typing"));
        // Out of time: not held, the sender has stopped waiting.
        for reason in ["deadline", "harness"] {
            let late = answer_typed(Err(busy(reason)), Typed::Nothing).unwrap_err();
            assert_eq!((late.code, waits_for_box(&late)), (code::BUSY, None), "{reason}");
        }
        // Ours is still in the box, or Enter went: it may have arrived, and isn't held to go in again.
        for t in [Typed::InBox, Typed::EnterSent] {
            let e = answer_typed(Err(busy("typing")), t).unwrap_err();
            assert!(crate::deliver::may_have_arrived(&e) && waits_for_box(&e).is_none());
        }
        assert_eq!(answer_typed(Ok(()), Typed::EnterSent).unwrap().via, Via::Typed);
    }
}
