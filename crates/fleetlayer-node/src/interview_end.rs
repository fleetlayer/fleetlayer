//! The end of a guest's interview on an interviewer node (sc-9183): the session is closed, its transcript handed to
//! the control plane (where only admins read it), and everything the session left is wiped: Claude Code's files in
//! the node's home and the interview folder's contents. The next guest's interview starts with nothing to read.

use std::path::{Path, PathBuf};

use base64::Engine as _;
use fleetlayer_protocol::link::{INTERVIEW_TRANSCRIPT_MAX, InterviewEnd, InterviewEnded, SessionAction};
use fleetlayer_protocol::rpc::{RpcError, code};

use crate::Node;
use crate::sessions::Session;

/// What Claude Code keeps in `~/.claude` about sessions: wiped between interviews. Its settings, which the node
/// refuses interviews over anyway, and nothing else of the node's are touched.
const WIPED: &[&str] =
    &["projects", "todos", "file-history", "session-env", "shell-snapshots", "debug", "history.jsonl"];

pub async fn end(node: &Node, e: InterviewEnd) -> Result<InterviewEnded, RpcError> {
    if node.role.is_none() {
        return Err(RpcError::refused(format!("{} isn't an interviewer node", node.name)));
    }
    if !e.tab.starts_with("guest-") || e.tab.contains(['/', '@', ':']) {
        return Err(RpcError::invalid_params("an interview's tab is guest-<name>"));
    }
    // Closed first, so its transcript is whole; nothing running in its tab is fine (it ended, or never started).
    let close = SessionAction::Close { discard_draft: true, force: true };
    match crate::act::here(node, &e.tab, close, "plugin:guests").await {
        Ok(_) => {}
        Err(err) if matches!(err.code, code::NO_SUCH | code::UNKNOWN_SESSION) => {}
        Err(err) => return Err(err),
    }
    // One guest per node, and only the plane's own interview lives here: another guest's tab still running is a
    // stray (a start that timed out but went on), closed too. Anything else running means something else is going on,
    // so nothing is wiped, and the control plane shows the node as stalled.
    let others: Vec<Session> =
        node.registry.all().await.into_iter().filter(|s| s.running() && s.tab() != Some(e.tab.as_str())).collect();
    let mut stay = vec![];
    for s in others {
        let tab = s.tab().unwrap_or_default().to_string();
        if !tab.starts_with("guest-") {
            stay.push(if tab.is_empty() { "a session with no tab".to_string() } else { tab });
            continue;
        }
        let close = SessionAction::Close { discard_draft: true, force: true };
        match crate::act::here(node, &tab, close, "plugin:guests").await {
            Ok(_) => tracing::info!(%tab, "closed a stray guest session before wiping"),
            Err(err) if matches!(err.code, code::NO_SUCH | code::UNKNOWN_SESSION) => {}
            Err(err) => stay.push(format!("{tab} ({})", err.message)),
        }
    }
    if !stay.is_empty() {
        return Err(RpcError::refused(format!(
            "still running on interviewer node {}: {}; nothing is wiped until they stop",
            node.name,
            stay.join(", ")
        )));
    }
    let claude = node.home.join(".claude");
    let (transcript, size, cut) = match e.session_id.as_deref().and_then(|id| find(&claude.join("projects"), id)) {
        Some(path) => read_tail(&path).map_err(|err| RpcError::internal(format!("{}: {err}", path.display())))?,
        None => (None, 0, false),
    };
    wipe(&claude, &node.home.join("interview")).map_err(RpcError::internal)?;
    tracing::info!(tab = %e.tab, size, "an interview ended: its transcript went to the control plane, and its files are wiped");
    Ok(InterviewEnded { transcript, size, cut })
}

/// `<projects>/<folder>/<id>.jsonl`, as Claude Code writes a session's transcript.
fn find(projects: &Path, id: &str) -> Option<PathBuf> {
    if !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    std::fs::read_dir(projects).ok()?.flatten().map(|d| d.path().join(format!("{id}.jsonl"))).find(|p| p.is_file())
}

/// The transcript, base64, its last [`INTERVIEW_TRANSCRIPT_MAX`] bytes when it's longer.
fn read_tail(path: &Path) -> std::io::Result<(Option<String>, u64, bool)> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path)?;
    let size = f.metadata()?.len();
    let cut = size > INTERVIEW_TRANSCRIPT_MAX;
    if cut {
        f.seek(SeekFrom::Start(size - INTERVIEW_TRANSCRIPT_MAX))?;
    }
    let mut b = Vec::new();
    f.take(INTERVIEW_TRANSCRIPT_MAX).read_to_end(&mut b)?;
    Ok((Some(base64::engine::general_purpose::STANDARD.encode(b)), size, cut))
}

/// Claude Code's session files and the interview folder's contents, gone. The folder itself stays (empty).
fn wipe(claude: &Path, folder: &Path) -> Result<(), String> {
    let gone = |p: &Path| -> Result<(), String> {
        let r = match std::fs::symlink_metadata(p) {
            Err(_) => return Ok(()),
            Ok(m) if m.is_dir() => std::fs::remove_dir_all(p),
            Ok(_) => std::fs::remove_file(p),
        };
        r.map_err(|e| format!("wiping {}: {e}", p.display()))
    };
    for w in WIPED {
        gone(&claude.join(w))?;
    }
    if let Ok(d) = std::fs::read_dir(folder) {
        for entry in d.flatten() {
            gone(&entry.path())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An interview's end hands back its transcript and wipes the session's files and the folder, keeping the rest of
    /// the home.
    #[tokio::test]
    async fn an_ended_interview_leaves_nothing_for_the_next() {
        let d = tempfile::tempdir().unwrap();
        let mut node = crate::Node::for_test(d.path());
        let e = InterviewEnd { tab: "guest-amber".into(), session_id: Some("abc-123".into()) };
        assert!(end(&node, e.clone()).await.unwrap_err().message.contains("isn't an interviewer node"));
        std::sync::Arc::get_mut(&mut node).unwrap().role = Some(crate::config::NodeRole::Interviewer);
        let project = d.path().join(".claude/projects/-home-intake-interview");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("abc-123.jsonl"), "{\"type\":\"user\"}\n").unwrap();
        std::fs::write(project.join("older.jsonl"), "{}\n").unwrap();
        std::fs::create_dir_all(d.path().join(".claude/todos")).unwrap();
        std::fs::write(d.path().join(".claude/history.jsonl"), "x\n").unwrap();
        std::fs::create_dir_all(d.path().join(".config/fleetlayer")).unwrap();
        std::fs::write(d.path().join(".config/fleetlayer/interviewer-api-key"), "k").unwrap();
        std::fs::create_dir_all(d.path().join("interview/sub")).unwrap();
        std::fs::write(d.path().join("interview/notes.txt"), "left behind").unwrap();

        let bad = InterviewEnd { tab: "desk".into(), session_id: None };
        assert!(end(&node, bad).await.is_err(), "only a guest's tab");
        let got = end(&node, e).await.unwrap();
        let text = base64::engine::general_purpose::STANDARD.decode(got.transcript.unwrap()).unwrap();
        assert_eq!(text, b"{\"type\":\"user\"}\n");
        assert_eq!((got.size, got.cut), (16, false));
        assert!(!d.path().join(".claude/projects").exists());
        assert!(!d.path().join(".claude/todos").exists() && !d.path().join(".claude/history.jsonl").exists());
        assert_eq!(std::fs::read_dir(d.path().join("interview")).unwrap().count(), 0, "the folder is empty");
        assert!(d.path().join(".config/fleetlayer/interviewer-api-key").exists(), "the node's own files stay");
        // Another session running on the node stalls the wipe, named, and leaves the folder alone.
        std::fs::write(d.path().join("interview/kept.txt"), "x").unwrap();
        let info: fleetlayer_protocol::acp::SessionInfo = serde_json::from_value(serde_json::json!({
            "sessionId": "s9", "title": "desk",
            "_meta": {"fleetlayer.dev/session": {"harness": "claude", "tab": "desk", "status": "idle", "running": true}}
        }))
        .unwrap();
        node.registry.replace("herdr", crate::sessions::Role::Manager, vec![info]).await;
        let stalled = end(&node, InterviewEnd { tab: "guest-amber".into(), session_id: None }).await.unwrap_err();
        assert!(stalled.message.contains("still running on interviewer node") && stalled.message.contains("desk"));
        assert!(d.path().join("interview/kept.txt").exists());
        node.registry.replace("herdr", crate::sessions::Role::Manager, vec![]).await;
        std::fs::remove_file(d.path().join("interview/kept.txt")).unwrap();
        // Ending again finds nothing and is fine.
        let again = end(&node, InterviewEnd { tab: "guest-amber".into(), session_id: Some("abc-123".into()) }).await;
        assert_eq!(again.unwrap().transcript, None);
    }
}
