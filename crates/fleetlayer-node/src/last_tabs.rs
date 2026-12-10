//! Each session's last tab name, kept after its tab closes (sc-10739): the registry forgets an ended session within the
//! hour, and resuming one by its ID then named its tab "resumed <id>", so messages to its old name went nowhere. Kept
//! in the node's state folder (`last-tabs.json`, session ID → `{tab, at}`), the newest [`KEEP`] of them.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Value, json};

use crate::Node;
use crate::sessions::Change;

/// How many sessions' names are kept: a few years of a busy machine's sessions, a few hundred kilobytes.
const KEEP: usize = 5000;

fn path(node: &Node) -> PathBuf {
    crate::sync::state_dir(node).join("last-tabs.json")
}

/// `link/session_tab`: the tab session `sessionId` last had here (sc-12076), from the registry while it remembers the
/// session, else as kept, as a resume of it would take it (`start.rs`). Names sealed: no tab is told the plane.
pub async fn answer(node: &Node, p: &Value) -> Result<Value, fleetlayer_protocol::rpc::RpcError> {
    let id = p["sessionId"].as_str().unwrap_or_default();
    if !crate::transcripts::is_session_id(id) {
        return Err(fleetlayer_protocol::rpc::RpcError::invalid_params("sessionId is a session's ID"));
    }
    if crate::sealed_names::on(node) {
        return Ok(json!({}));
    }
    let tab = match node.registry.get(id).await {
        Some(s) => s.tab().map(str::to_string),
        None => of(node, id),
    };
    Ok(json!({ "tab": tab }))
}

/// The tab session `id` last had on this node, if it's kept.
pub fn of(node: &Node, id: &str) -> Option<String> {
    tab_in(&crate::sync::read_map(&path(node)), id)
}

fn tab_in(map: &HashMap<String, Value>, id: &str) -> Option<String> {
    map.get(id)?["tab"].as_str().filter(|t| !t.is_empty()).map(str::to_string)
}

/// Keep every session's tab as the registry reports it, for the node's lifetime.
pub async fn keep(node: Arc<Node>) {
    let file = path(&node);
    let mut map = crate::sync::read_map(&file);
    let mut changes = node.registry.subscribe();
    let mut sessions = node.registry.all().await;
    loop {
        let named: Vec<(&str, Option<&str>)> = sessions.iter().map(|s| (s.session_id.as_str(), s.tab())).collect();
        if note(&mut map, &named, jiff::Timestamp::now().as_second())
            && let Err(e) = crate::sync::write_map(&file, &map)
        {
            tracing::warn!(file = %file.display(), "keeping sessions' tab names: {e}");
        }
        sessions = match changes.recv().await {
            Ok(Change::Updated { session }) => vec![*session],
            Ok(Change::Removed { .. }) => vec![],
            Ok(Change::Reset) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => node.registry.all().await,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
        };
    }
}

/// Note each session's tab where it changed, keeping the newest [`KEEP`]: whether anything changed.
fn note(map: &mut HashMap<String, Value>, sessions: &[(&str, Option<&str>)], now: i64) -> bool {
    let mut changed = false;
    for (id, tab) in sessions {
        let Some(tab) = tab.filter(|t| !t.is_empty() && !fleetlayer_protocol::ext::reserved_tab(t)) else {
            continue;
        };
        if tab_in(map, id).as_deref() != Some(tab) {
            map.insert(id.to_string(), json!({"tab": tab, "at": now}));
            changed = true;
        }
    }
    if map.len() > KEEP {
        let mut by_age: Vec<(i64, String)> =
            map.iter().map(|(id, v)| (v["at"].as_i64().unwrap_or(0), id.clone())).collect();
        by_age.sort();
        for (_, id) in by_age.into_iter().take(map.len() - KEEP) {
            map.remove(&id);
        }
        changed = true;
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tab is noted when it's new or renamed, never cleared by a session reported without one, and the oldest names
    /// go past the limit.
    #[test]
    fn keeps_each_sessions_newest_tab() {
        let mut map = HashMap::new();
        assert!(note(&mut map, &[("s1", Some("fleetlayer explainer")), ("s2", None)], 1));
        assert_eq!(tab_in(&map, "s1").as_deref(), Some("fleetlayer explainer"));
        assert_eq!(tab_in(&map, "s2"), None);
        assert!(!note(&mut map, &[("s1", Some("fleetlayer explainer"))], 2), "unchanged");
        assert!(!note(&mut map, &[("s1", None)], 3), "a report without a tab keeps the old one");
        assert!(note(&mut map, &[("s1", Some("explainer v2"))], 4));
        assert_eq!(tab_in(&map, "s1").as_deref(), Some("explainer v2"));

        for i in 0..KEEP + 3 {
            note(&mut map, &[(&format!("x{i}"), Some("t"))], 10 + i as i64);
        }
        assert_eq!(map.len(), KEEP);
        assert!(tab_in(&map, "s1").is_none(), "the oldest went first");
        assert!(tab_in(&map, &format!("x{}", KEEP + 2)).is_some());
    }

    /// `link/session_tab` answers an ended session's kept tab, by an ID's shape only, and nothing while names are
    /// sealed (sc-12076).
    #[tokio::test]
    async fn the_plane_is_told_an_ended_sessions_last_tab() {
        crate::test_watchdog::watch();
        let home = tempfile::tempdir().unwrap();
        let node = Node::for_test(home.path());
        let id = "f87c62a6-a681-4f5a-ae46-4dc3993e03ac";
        let mut map = HashMap::new();
        note(&mut map, &[(id, Some("emreach"))], 1);
        crate::sync::write_map(&path(&node), &map).unwrap();
        assert_eq!(answer(&node, &json!({"sessionId": id})).await.unwrap(), json!({"tab": "emreach"}));
        let other = "00000000-0000-0000-0000-000000000000";
        assert_eq!(answer(&node, &json!({"sessionId": other})).await.unwrap(), json!({"tab": null}));
        assert!(answer(&node, &json!({"sessionId": "emreach"})).await.is_err(), "a name isn't asked about");
        crate::sealed_names::start(&node);
        assert_eq!(answer(&node, &json!({"sessionId": id})).await.unwrap(), json!({}));
    }
}
