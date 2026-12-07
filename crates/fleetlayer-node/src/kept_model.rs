//! The model a person moved a session to, kept so the session comes back on it.
//!
//! A model chosen from the phone or the dashboard holds "for this session only" (`act/model.rs`), which Claude Code
//! keeps only while the process runs: resumed without `--model`, the session is back on the default. So when this
//! node itself closes and resumes a session (a restart, a move to another account, a switch that went back), it
//! passes the model the person chose. Kept in the state directory (`moved-models.json`), since the node restarts
//! more often than its sessions do.

use serde::{Deserialize, Serialize};

use crate::Node;

/// How many sessions' choices are kept: the oldest go first.
const MAX: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Kept {
    session: String,
    /// The value the harness takes (`opus`), as its model list names it.
    model: String,
}

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn path(node: &Node) -> std::path::PathBuf {
    crate::sync::state_dir(node).join("moved-models.json")
}

fn load(path: &std::path::Path) -> Vec<Kept> {
    std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Keep `model` as the one a person chose for `session`.
pub async fn record(node: &Node, session: &str, model: &str) {
    let _held = LOCK.lock().await;
    if let Err(e) = keep(&path(node), session, model) {
        tracing::warn!(%session, "the model chosen for a session isn't kept for its next resume: {e}");
    }
}

fn keep(path: &std::path::Path, session: &str, model: &str) -> Result<(), String> {
    let mut list = load(path);
    list.retain(|k| k.session != session);
    list.push(Kept { session: session.into(), model: model.into() });
    if list.len() > MAX {
        list.drain(..list.len() - MAX);
    }
    let b = serde_json::to_vec(&list).map_err(|e| e.to_string())?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    crate::inbox::write_private(path, &b).map_err(|e| e.to_string())
}

fn kept(path: &std::path::Path, session: &str) -> Option<String> {
    load(path).into_iter().find(|k| k.session == session).map(|k| k.model)
}

/// Whether to resume with `kept` when the session reports `now`.
fn stands(kept: &str, now: Option<&str>) -> bool {
    now.is_none_or(|n| n == kept)
}

/// The model to resume `session` with: the one a person chose for it, unless the session now reports another (they
/// changed it again at its terminal, and that choice was theirs too).
pub async fn of(node: &Node, session: &str) -> Option<String> {
    let kept = {
        let _held = LOCK.lock().await;
        kept(&path(node), session)?
    };
    let now = node.registry.get(session).await.and_then(|s| s.meta.model.and_then(|m| m.value));
    stands(&kept, now.as_deref()).then_some(kept)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_choice_is_kept_per_session_and_the_oldest_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state/moved-models.json");
        assert_eq!(kept(&path, "a"), None);
        keep(&path, "a", "opus").unwrap();
        keep(&path, "b", "haiku").unwrap();
        keep(&path, "a", "fable").unwrap();
        assert_eq!(kept(&path, "a").as_deref(), Some("fable"));
        assert_eq!(kept(&path, "b").as_deref(), Some("haiku"));
        assert_eq!(load(&path).len(), 2);
        for n in 0..MAX {
            keep(&path, &format!("s{n}"), "sonnet").unwrap();
        }
        assert_eq!(load(&path).len(), MAX);
        assert_eq!(kept(&path, "a"), None, "the oldest went");
        assert_eq!(kept(&path, "s0").as_deref(), Some("sonnet"));
    }

    #[test]
    fn a_model_changed_again_at_the_terminal_stands() {
        assert!(stands("opus", None), "nothing reported: the choice is used");
        assert!(stands("opus", Some("opus")));
        assert!(!stands("opus", Some("haiku")), "they changed it themselves since");
    }
}
