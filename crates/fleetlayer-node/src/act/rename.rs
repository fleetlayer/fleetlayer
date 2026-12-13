//! A person's rename of a session's tab (`SessionAction::Rename`, `POST /v1/sessions/rename`, sc-12754), already
//! allowed by the control plane: the session manager renames the tab, and the node waits for its list to show the
//! new name, so the answer and the plane's record agree.

use std::time::{Duration, Instant};

use fleetlayer_plugin::Peer;
use fleetlayer_protocol::ext::{self, SessionManagerRole, rename_problem};
use fleetlayer_protocol::link::SessionActed;
use fleetlayer_protocol::rpc::{RpcError, code};
use serde_json::{Value, json};

use super::acted;
use crate::Node;
use crate::sessions::Session;

/// How long the node waits for its list to show the new name once the manager has renamed the tab.
const SHOWN_WITHIN: Duration = Duration::from_secs(5);

pub(super) async fn rename(
    node: &Node,
    peer: &Peer,
    role: &SessionManagerRole,
    session: &Session,
    tab: &str,
    caller: &str,
) -> Result<SessionActed, RpcError> {
    if let Some(problem) = rename_problem(tab) {
        return Err(RpcError::invalid_params(problem));
    }
    let manager = session.manager.as_deref().unwrap_or("its session manager");
    if !role.rename {
        return Err(RpcError::refused(format!("{manager} can't rename its sessions: rename the tab there")));
    }
    if session.tab() == Some(tab) {
        return Ok(acted(node, session, "unchanged"));
    }
    let others = node.registry.all().await;
    if others.iter().any(|s| s.session_id != session.session_id && s.ended.is_none() && s.tab() == Some(tab))
        || crate::start::starting_tab(tab)
    {
        let mut e = RpcError::new(code::BUSY, format!("another session on {} is named {tab}", node.name));
        e.data = Some(json!({"reason": "name_taken"}));
        return Err(e);
    }
    let r = json!({"sessionId": session.manager_session_id(), "tab": tab});
    peer.request_within::<_, Value>(ext::method::SESSION_RENAME, &r, Duration::from_secs(15)).await?;
    tracing::info!(session = %session.session_id, from = ?session.tab(), to = %tab, %caller, "renamed a session");
    // Its harness plugin learns the new tab too (Codex records the tab each thread is for): a plugin that doesn't keep
    // one answers method not found, and the rename stands either way.
    if let Some(plugin) = session.harness_plugin.as_deref().and_then(|h| node.plugin(h))
        && let Some(harness) = plugin.peer().await
    {
        let r = json!({"sessionId": session.session_id, "tab": tab});
        if let Err(e) = harness.request_within::<_, Value>(ext::method::HARNESS_TAB, &r, Duration::from_secs(5)).await
            && e.code != fleetlayer_protocol::rpc::code::METHOD_NOT_FOUND
        {
            tracing::warn!(session = %session.session_id, "its harness plugin didn't take the new tab: {}", e.message);
        }
    }
    // The manager says its tabs changed, and the node lists them again: wait for that, so the answer names the session
    // as everyone now sees it.
    let end = Instant::now() + SHOWN_WITHIN;
    loop {
        let now = node.registry.get(&session.session_id).await;
        if let Some(s) = now.as_ref().filter(|s| s.tab() == Some(tab)) {
            return Ok(acted(node, s, "renamed"));
        }
        if Instant::now() >= end {
            let mut done = acted(node, now.as_ref().unwrap_or(session), "renamed");
            done.tab = Some(tab.to_string());
            return Ok(done);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}
