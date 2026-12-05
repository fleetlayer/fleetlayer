//! Switching a session to another harness (`fleetlayer session switch`, `docs/usage.md`): the old session writes its
//! handoff note, and once it's idle this node closes it and starts the new harness in the same tab and folder with
//! the handoff, which the control plane links to the old one, giving the new session its usage tier and parent. If
//! the new one doesn't start, the old one is resumed by its ID with a line saying why, so the work is never left with
//! no session. A turn is never cut: the switch waits for the old session to be idle.

use std::sync::Arc;
use std::time::Duration;

use fleetlayer_protocol::ext::Status;
use fleetlayer_protocol::link::{SessionAction, StartSpec};
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};

use crate::Node;
use crate::sessions::Session;

/// How long the switch waits for the old session to go idle (finish its turn, or the person to answer its prompt).
const IDLE_WITHIN: Duration = Duration::from_secs(30 * 60);
/// How long it waits for the closed session's tab to go.
const CLOSED_WITHIN: Duration = Duration::from_secs(60);

/// What `node/session_switch` asks for.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ask {
    /// The session to switch: a tab or session ID on this node, or the caller when absent.
    pub to: Option<String>,
    pub harness: String,
    pub note: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub why: Option<String>,
}

/// Start a switch: answered at once (the old session is often the caller, still in its turn), carried out in the
/// background once it's idle. Refused here for a session on another node, a harness it already runs, or no note.
pub async fn start(node: &Arc<Node>, ask: Ask, caller: Option<&Session>) -> Result<Value, RpcError> {
    let old = match ask.to.as_deref() {
        None => caller
            .cloned()
            .ok_or_else(|| RpcError::invalid_params("say which session to switch: a shell isn't a session"))?,
        Some(t) => match crate::deliver::parse_address(t) {
            (_, Some(n)) if n != node.name => {
                return Err(RpcError::refused(format!(
                    "{t} is on another node: run fleetlayer session switch on {n}, where it runs"
                )));
            }
            (name, _) => crate::deliver::resolve(node, name).await?,
        },
    };
    let from_harness = old.meta.harness.clone().unwrap_or_default();
    if from_harness.split('-').next() == Some(ask.harness.as_str()) {
        return Err(RpcError::invalid_params(format!("it already runs {}", ask.harness)));
    }
    if ask.note.as_deref().is_none_or(|n| n.trim().is_empty()) {
        return Err(RpcError::invalid_params(
            "write a handoff note first (--note or --note-file): where things stand, what's next, what to watch out for",
        ));
    }
    let tab = old.tab().map(str::to_string).ok_or_else(|| {
        RpcError::invalid_params("a session with no tab name can't be switched in place: hand it off instead")
    })?;
    let cwd =
        old.cwd.clone().ok_or_else(|| RpcError::invalid_params("its folder isn't known, so it can't be switched"))?;
    let caller_name = Session::caller_on(node, caller).await?;
    let answer = json!({"switching": format!("{tab}@{}", node.name), "to": ask.harness,
        "when": "once it's idle: if it's you, end your turn now"});
    tokio::spawn(run(node.clone(), old, tab, cwd, from_harness, ask, caller_name));
    Ok(answer)
}

fn idle(s: &Session) -> bool {
    matches!(s.status(), Status::Idle | Status::Done) && s.meta.blocked_prompt().is_none()
}

async fn run(node: Arc<Node>, old: Session, tab: String, cwd: String, from: String, ask: Ask, caller: String) {
    let id = old.session_id.clone();
    let who = format!("{tab}@{}", node.name);
    // Idle first: a turn is never cut mid-change.
    let deadline = tokio::time::Instant::now() + IDLE_WITHIN;
    loop {
        match node.registry.get(&id).await {
            Some(s) if idle(&s) => break,
            Some(_) if tokio::time::Instant::now() < deadline => tokio::time::sleep(Duration::from_secs(2)).await,
            Some(_) => {
                tell(&node, &id, &format!(
                    "The switch to {} didn't happen: this session wasn't idle within {} minutes. Run fleetlayer session \
                     switch again once you've stopped.",
                    ask.harness,
                    IDLE_WITHIN.as_secs() / 60
                ))
                .await;
                return;
            }
            None => {
                tracing::info!(session = %who, "a session to switch ended before it went idle");
                return;
            }
        }
    }
    if let Err(e) =
        crate::act::act(&node, &id, SessionAction::Close { discard_draft: false }, ask.why.clone(), caller.clone(), None)
            .await
    {
        tell(
            &node,
            &id,
            &format!("The switch to {} didn't happen: this session couldn't be closed ({}).", ask.harness, e.message),
        )
        .await;
        return;
    }
    let deadline = tokio::time::Instant::now() + CLOSED_WITHIN;
    while node.registry.get(&id).await.is_some_and(|s| s.running()) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    // In the session manager it ran in: the new agent takes over its tab, not a tab in another manager.
    let manager = old.manager.clone();
    let handoff = crate::handoffs::Ask {
        to: node.name.clone(),
        note: ask.note.clone(),
        harness: Some(ask.harness.clone()),
        model: ask.model.clone(),
        effort: ask.effort.clone(),
        why: ask.why.clone(),
        manager: manager.clone(),
        ..Default::default()
    };
    match crate::handoffs::send(&node, who.clone(), Some(&old), tab.clone(), cwd.clone(), handoff, None, true).await {
        Ok(h) => tracing::info!(session = %who, handoff = %h.handoff, to = %ask.harness, "switched"),
        Err(e) => {
            tracing::warn!(session = %who, to = %ask.harness, "the switch's new session didn't start: {}", e.message);
            // Carry on where it was: the same session, resumed by its ID, told why.
            let spec = StartSpec {
                tab: Some(tab),
                cwd: Some(cwd),
                harness: Some(from.clone()),
                prompt: Some(format!("{} didn't start: {}; carrying on here.", ask.harness, e.message)),
                resume: Some(id.clone()),
                model: None,
                effort: None,
                notify: None,
                profile: None,
                manager,
                preset: None,
            };
            if let Err(e2) = crate::start::open(&node, spec, None, ask.why.clone(), None, None).await {
                tracing::error!(session = %who, "the switch failed and the old session couldn't be resumed: {}", e2.message);
            }
        }
    }
}

/// A line to the session about its switch, from this node.
async fn tell(node: &Node, session_id: &str, text: &str) {
    let from = fleetlayer_protocol::ext::From { label: "Fleetlayer".into(), ..Default::default() };
    let marks = crate::deliver::Marks { queue: true, ..Default::default() };
    if let Err(e) = crate::deliver::send(node, session_id, text, from, None, marks).await {
        tracing::info!(session = %session_id, "couldn't tell a session about its switch: {}", e.message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::Role;
    use fleetlayer_protocol::acp::SessionInfo;
    use fleetlayer_protocol::ext;

    async fn node_with_worker() -> Arc<Node> {
        let d = tempfile::tempdir().unwrap();
        let node = Node::for_test(d.path());
        let meta =
            ext::SessionMeta { harness: Some("claude".into()), tab: Some("worker".into()), ..Default::default() };
        let info = SessionInfo {
            session_id: "s1".into(),
            cwd: Some("/home/me/app".into()),
            title: None,
            updated_at: None,
            meta: Some(ext::meta_with(ext::meta_key::SESSION, &meta)),
        };
        node.registry.replace("herdr", Role::Manager, vec![info]).await;
        node
    }

    fn ask(to: &str, harness: &str, note: Option<&str>) -> Ask {
        Ask { to: Some(to.into()), harness: harness.into(), note: note.map(str::to_string), ..Default::default() }
    }

    #[tokio::test]
    async fn a_switch_needs_a_note_another_harness_and_the_sessions_own_node() {
        crate::test_watchdog::watch();
        let node = node_with_worker().await;
        let e = start(&node, ask("worker", "codex", None), None).await.unwrap_err();
        assert!(e.message.contains("write a handoff note first"), "{}", e.message);
        let e = start(&node, ask("worker", "claude", Some("n")), None).await.unwrap_err();
        assert!(e.message.contains("already runs claude"), "{}", e.message);
        let e = start(&node, ask("worker@server", "codex", Some("n")), None).await.unwrap_err();
        assert!(e.message.contains("run fleetlayer session switch on server"), "{}", e.message);
        let e = start(&node, Ask { harness: "codex".into(), note: Some("n".into()), ..Default::default() }, None)
            .await
            .unwrap_err();
        assert!(e.message.contains("a shell isn't a session"), "{}", e.message);
    }
}
