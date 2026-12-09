//! The account a session runs on (sc-9546). Before every start and resume the node asks the plugin whose role is
//! `accounts` for the session's harness (ai-auth for Claude Code) which account to use, and the session manager starts
//! the agent with the variables it answers, so the first request already goes to an account with room. Without this,
//! a new or resumed Claude session started on Claude Code's own sign-in, and when that account was spent its first
//! turn stopped on the usage-limit menu before the account rotator could move it.
//!
//! A session that shows the usage-limit menu anyway (its account filled up mid-turn, and the rotator didn't move it)
//! is moved here: the plugin counts its account spent and names another with room, and the node takes the menu down,
//! closes the session and resumes it by its ID on that account, telling it to carry on. The menu is never answered
//! with anything that spends money (its "Add funds"). When no account has room, the menu stays, as a question.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use fleetlayer_protocol::ext::{self, AccountPick, AccountPicked};
use fleetlayer_protocol::link::{SessionAction, StartSpec};

use crate::Node;
use crate::sessions::Session;

/// How long the plugin has to answer: a start waits for it.
const PICK_WITHIN: Duration = Duration::from_secs(10);
/// One move per session in this long: a session that meets the limit again on its new account (a reading that was
/// behind) stays on the menu, as a question, instead of being moved round and round.
const MOVE_EVERY: Duration = Duration::from_secs(30 * 60);
/// How long a move waits for the closed session's tab to go.
const CLOSED_WITHIN: Duration = Duration::from_secs(60);

/// What a move says to the session it resumed: it was cut off mid-turn.
pub fn moved_prompt(limit: &str, to: &str) -> String {
    format!(
        "From Fleetlayer: this session's Claude account hit its usage limit ({limit}), so it was moved to {to} and \
         resumed. Carry on where you left off."
    )
}

/// The account for a session of `harness` to start, resume (`session`) or move (`limited`) on, from the first plugin
/// that chooses accounts for it. None when no plugin does, or it doesn't answer: the session starts as before.
pub async fn pick(node: &Node, harness: &str, session: Option<&str>, limited: bool) -> Option<AccountPicked> {
    for p in &node.plugins {
        if !p.roles().await.accounts.is_some_and(|r| r.harnesses.iter().any(|h| h == harness)) {
            continue;
        }
        let Some(peer) = p.peer().await else { continue };
        let ask = AccountPick { harness: harness.into(), session_id: session.map(str::to_string), limited };
        match peer.request_within::<_, AccountPicked>(ext::method::HARNESS_ACCOUNT, &ask, PICK_WITHIN).await {
            Ok(a) => return Some(a),
            Err(e) => tracing::warn!(plugin = %p.name(), %harness, "couldn't choose an account: {}", e.message),
        }
    }
    None
}

/// The variables to start a session with: the chosen account's, else none.
pub async fn start_env(
    node: &Node,
    harness: &str,
    session: Option<&str>,
) -> std::collections::BTreeMap<String, String> {
    match pick(node, harness, session, false).await {
        Some(a) if !a.env.is_empty() => {
            tracing::info!(%harness, ?session, account = ?a.account, "starting on the account with the most room");
            a.env
        }
        Some(a) => {
            tracing::info!(%harness, ?session, why = ?a.why, "no account chosen: starting on the default");
            Default::default()
        }
        None => Default::default(),
    }
}

static MOVED: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(Default::default);

/// Whether a session may be moved now, noting the move: once per [`MOVE_EVERY`].
fn may_move(session_id: &str, now: Instant) -> bool {
    let mut moved = MOVED.lock().unwrap_or_else(|e| e.into_inner());
    moved.retain(|_, at| now.duration_since(*at) < MOVE_EVERY);
    if moved.contains_key(session_id) {
        return false;
    }
    moved.insert(session_id.to_string(), now);
    true
}

/// A Claude session shows the usage-limit menu (`limit`, its line): move it to an account with room, in the
/// background. Nothing for another harness, a session with no tab or folder to resume it in, or one moved lately.
pub fn limit_shown(node: &Arc<Node>, session: &Session, limit: &str) {
    if session.meta.harness.as_deref().is_some_and(|h| h != "claude") || !session.running() {
        return;
    }
    let (Some(tab), Some(cwd)) = (session.tab().map(str::to_string), session.cwd.clone()) else { return };
    if !may_move(&session.session_id, Instant::now()) {
        return;
    }
    tokio::spawn(move_off(node.clone(), session.clone(), tab, cwd, limit.to_string()));
}

async fn move_off(node: Arc<Node>, s: Session, tab: String, cwd: String, limit: String) {
    let id = s.session_id.clone();
    let Some(to) = pick(&node, "claude", Some(&id), true).await else { return };
    let account = match (&to.account, to.env.is_empty(), to.same) {
        (Some(a), false, false) => a.clone(),
        _ => {
            tracing::info!(session = %id, %tab, why = ?to.why, "a session at its usage limit stays: no other account has room");
            return;
        }
    };
    tracing::warn!(session = %id, %tab, from = ?to.current, to = %account, "moving a session off its full account");
    // "Stop and wait" only takes the menu down: the session takes input again, and closes like any idle one.
    if let Some(peer) = manager_peer(&node, &s).await {
        let keys = ext::SessionKeys {
            session_id: s.manager_session_id().to_string(),
            steps: vec![ext::KeyStep::Key("1".into())],
        };
        if let Err(e) = peer.request_within::<_, serde_json::Value>(ext::method::SESSION_KEYS, &keys, PICK_WITHIN).await
        {
            tracing::info!(session = %id, "couldn't take the usage-limit menu down: {}", e.message);
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let why = format!("its account hit its usage limit ({limit}); moving it to {account}");
    // A draft someone typed is never thrown away: the close refuses, and the session stays where it is.
    let close = SessionAction::Close { discard_draft: false, force: true };
    if let Err(e) = crate::act::act(&node, &id, close, Some(why.clone()), "fleetlayer accounts".into(), None).await {
        tracing::warn!(session = %id, %tab, "a session at its usage limit couldn't be closed to move it: {}", e.message);
        return;
    }
    let deadline = tokio::time::Instant::now() + CLOSED_WITHIN;
    while node.registry.get(&id).await.is_some_and(|s| s.running()) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    // The resume asks for the account again (its own start does), and gets the same answer: the old one now counts
    // spent.
    let spec = StartSpec {
        tab: Some(tab.clone()),
        cwd: Some(cwd),
        harness: Some("claude".into()),
        prompt: Some(moved_prompt(&limit, &account)),
        resume: Some(id.clone()),
        model: crate::kept_model::of(&node, &id).await,
        manager: s.manager.clone(),
        ..Default::default()
    };
    match crate::start::open(&node, spec, None, Some(why), None, None).await {
        Ok(_) => tracing::info!(session = %id, %tab, to = %account, "moved a session off its full account"),
        Err(e) => tracing::error!(session = %id, %tab, "a session closed to move it didn't resume: {}", e.message),
    }
}

async fn manager_peer(node: &Node, s: &Session) -> Option<fleetlayer_plugin::Peer> {
    node.plugin(s.manager.as_deref()?)?.peer().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_is_moved_once_in_half_an_hour() {
        let t = Instant::now();
        assert!(may_move("moved-once", t));
        assert!(!may_move("moved-once", t + Duration::from_secs(60)), "it met the limit again: it stays on the menu");
        assert!(may_move("another", t));
        assert!(may_move("moved-once", t + MOVE_EVERY + Duration::from_secs(1)));
    }

    #[test]
    fn the_moved_session_is_told_to_carry_on() {
        let p = moved_prompt("You've hit your weekly limit · resets Dec 9", "account 4 (c@example.com, week 21%)");
        assert!(p.contains("moved to account 4") && p.contains("Carry on"), "{p}");
    }
}
