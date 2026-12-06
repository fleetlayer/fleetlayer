//! Which running sessions need a restart to pick up a change (sc-10469): their harness plugin's reasons (a newer
//! Claude Code installed) and the node's own. A session keeps the Fleetlayer MCP tools it listed when it started: the
//! bridge outlives a node restart, and the server doesn't announce a changed list. So when an updated node offers a
//! different list, every session that started before it needs a restart to see the new tools.
//!
//! The tools' hash and when it last changed are kept in `mcp-tools-seen.json` in the node's state folder. A node that
//! has never kept it records the list as it is and flags nothing.

use std::sync::OnceLock;

use jiff::Timestamp;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::Node;

/// When the tools this node's sessions get last changed, as this node started.
static TOOLS_CHANGED: OnceLock<Timestamp> = OnceLock::new();

/// The reason given to a session that started before the tools changed.
pub const TOOLS_REASON: &str = "Fleetlayer's MCP tools changed since it started (the node was updated)";

/// Note the tools this node offers now, before any plugin lists a session.
pub fn at_start(node: &Node) {
    let path = crate::sync::state_dir(node).join("mcp-tools-seen.json");
    let hash = hex::encode(Sha256::digest(crate::mcp_server::offered(node).to_string().as_bytes()));
    let kept: serde_json::Value =
        std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let (since, write) = changed_at(&kept, &hash, Timestamp::now());
    if write {
        let body = json!({"hash": hash, "since": since.to_string()}).to_string();
        if let Err(e) = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&path, body))
        {
            tracing::warn!(path = %path.display(), "couldn't keep the MCP tools' hash: {e}");
        }
    }
    let _ = TOOLS_CHANGED.set(since);
}

/// When the tools last changed, given what was kept, and whether to keep the answer. Nothing kept: the epoch, so no
/// session is flagged by a node's first run.
fn changed_at(kept: &serde_json::Value, hash: &str, now: Timestamp) -> (Timestamp, bool) {
    let since = kept["since"].as_str().and_then(|s| s.parse::<Timestamp>().ok());
    match (kept["hash"].as_str(), since) {
        (Some(h), Some(s)) if h == hash => (s, false),
        (Some(_), _) => (now, true),
        (None, _) => (Timestamp::UNIX_EPOCH, true),
    }
}

/// A session's reasons: its plugin's, and the node's when its agent started before the tools changed. `None` when its
/// plugin doesn't say (an older plugin) and the node has nothing to add.
pub fn reasons(
    plugin: Option<Vec<String>>,
    started_at: Option<Timestamp>,
    harness: Option<&str>,
) -> Option<Vec<String>> {
    with_tools(plugin, started_at, harness, TOOLS_CHANGED.get().copied())
}

fn with_tools(
    plugin: Option<Vec<String>>,
    started_at: Option<Timestamp>,
    harness: Option<&str>,
    changed: Option<Timestamp>,
) -> Option<Vec<String>> {
    let tools = matches!(harness, Some("claude" | "codex")) && started_at.zip(changed).is_some_and(|(s, c)| s < c);
    match (plugin, tools) {
        (p, false) => p,
        (p, true) => Some(p.unwrap_or_default().into_iter().chain([TOOLS_REASON.to_string()]).collect()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tools_change_time_moves_only_when_the_list_does() {
        let now: Timestamp = "2026-12-07T10:00:00Z".parse().unwrap();
        let then = "2026-12-01T00:00:00Z";
        assert_eq!(changed_at(&json!(null), "a", now), (Timestamp::UNIX_EPOCH, true), "first run: nothing flagged");
        assert_eq!(changed_at(&json!({"hash": "a", "since": then}), "a", now), (then.parse().unwrap(), false));
        assert_eq!(changed_at(&json!({"hash": "a", "since": then}), "b", now), (now, true), "a new list: now");
    }

    #[test]
    fn a_session_older_than_the_tools_is_told_with_its_plugins_reasons() {
        let changed: Timestamp = "2026-12-07T10:00:00Z".parse().unwrap();
        let (before, after) = ("2026-12-07T09:00:00Z".parse().ok(), "2026-12-07T11:00:00Z".parse().ok());
        let upgrade = vec!["Claude Code 2.1.338 is installed, and it runs 2.1.337".to_string()];
        assert_eq!(
            with_tools(Some(upgrade.clone()), before, Some("claude"), Some(changed)),
            Some(vec![upgrade[0].clone(), TOOLS_REASON.to_string()])
        );
        assert_eq!(with_tools(Some(vec![]), after, Some("claude"), Some(changed)), Some(vec![]));
        assert_eq!(with_tools(None, before, Some("codex"), Some(changed)), Some(vec![TOOLS_REASON.to_string()]));
        assert_eq!(
            with_tools(None, before, Some("pi"), Some(changed)),
            None,
            "only harnesses given the tools at start"
        );
        assert_eq!(with_tools(None, None, Some("claude"), Some(changed)), None, "no start time: not known");
    }
}
