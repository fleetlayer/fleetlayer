//! The reply window, kept by the node whose session would be answered (sc-10963).
//!
//! An `only` rule lets a message through when it's a reply: its target messaged its sender within the reply window
//! ([`fleetlayer_protocol::session_rules::REPLY_WINDOW_MS`]). With names sealed the receiving node checks the rules
//! for single sessions, and whether a message is a reply must not be the word of the party a rule guards against: not
//! the plane (which used to say so), nor the sender's node. So this node keeps, for each of its own sessions, which
//! sessions it messaged by sealed address: the node it sealed the address to (this node chose it, by that node's key)
//! and the name the session gave (a tab, or a session ID). A message that came by sealed address is a reply when its
//! target sent one here to the node and name its sender's node vouched for.
//!
//! A tab a session messaged can be closed and taken by another session on that node within the window: that one's
//! messages count as replies too. Docs: envelopes.md, "Rules for single sessions".

use std::collections::BTreeMap;
use std::sync::Mutex;

use fleetlayer_protocol::session_rules::REPLY_WINDOW_MS;
use serde::{Deserialize, Serialize};

use crate::Node;

/// The most sends kept per session: the oldest go first.
const PER_SESSION: usize = 256;

/// One message a session here sent by sealed address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Sent {
    /// The node it was sealed to.
    node: String,
    /// The name it was sent to there: a tab, or a session ID.
    to: String,
    /// When, in milliseconds.
    at: i64,
}

/// Each session's sends, by its session ID.
type Kept = BTreeMap<String, Vec<Sent>>;

static LOCK: Mutex<()> = Mutex::new(());

fn path(node: &Node) -> std::path::PathBuf {
    crate::sync::state_dir(node).join("replies.json")
}

fn load(node: &Node) -> Kept {
    match std::fs::read(path(node)) {
        Ok(b) => serde_json::from_slice(&b).unwrap_or_else(|e| {
            tracing::error!("replies.json can't be read, so no message counts as a reply until it's written again: {e}");
            Kept::new()
        }),
        Err(_) => Kept::new(),
    }
}

/// Write `kept` so that a crash leaves the old file or the new one.
fn save(node: &Node, kept: &Kept) -> std::io::Result<()> {
    use std::io::Write as _;
    let p = path(node);
    let tmp = p.with_extension("json.tmp");
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(&serde_json::to_vec(kept).unwrap_or_default())?;
    f.sync_all()?;
    std::fs::rename(&tmp, &p)?;
    if let Some(dir) = p.parent() {
        std::fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

fn prune(kept: &mut Kept, now: i64) {
    for sent in kept.values_mut() {
        sent.retain(|s| now - s.at < REPLY_WINDOW_MS);
    }
    kept.retain(|_, sent| !sent.is_empty());
}

/// Note that this node's session `session` sent a message, by sealed address, to the session named `to` on `target`.
pub fn note(node: &Node, session: &str, target: &str, to: &str) {
    note_at(node, session, target, to, now_ms());
}

fn note_at(node: &Node, session: &str, target: &str, to: &str, now: i64) {
    let _one = LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut kept = load(node);
    prune(&mut kept, now);
    let sent = kept.entry(session.to_string()).or_default();
    sent.retain(|s| !(s.node == target && s.to == to));
    sent.push(Sent { node: target.into(), to: to.into(), at: now });
    if sent.len() > PER_SESSION {
        let over = sent.len() - PER_SESSION;
        sent.drain(..over);
    }
    if let Err(e) = save(node, &kept) {
        tracing::error!("replies.json can't be written, so a reply to this message may not count as one: {e}");
    }
}

/// Whether a message to this node's session `session` from the session its node vouched for (`sender_node`, its ID and
/// its tab) is a reply: `session` messaged that node, by the sender's ID or tab, within the reply window.
pub fn replied(node: &Node, session: &str, sender_node: &str, sender_id: Option<&str>, sender_tab: Option<&str>) -> bool {
    replied_at(node, session, sender_node, sender_id, sender_tab, now_ms())
}

fn replied_at(
    node: &Node,
    session: &str,
    sender_node: &str,
    sender_id: Option<&str>,
    sender_tab: Option<&str>,
    now: i64,
) -> bool {
    let _one = LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let kept = load(node);
    kept.get(session).is_some_and(|sent| {
        sent.iter().any(|s| {
            s.node == sender_node
                && now - s.at < REPLY_WINDOW_MS
                && (sender_id == Some(s.to.as_str()) || sender_tab == Some(s.to.as_str()))
        })
    })
}

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_is_a_message_from_a_session_this_one_messaged_on_that_node_within_the_window() {
        let dir = tempfile::tempdir().unwrap();
        let node = Node::for_test(dir.path());
        let t0 = 1_765_000_000_000;
        note_at(&node, "T", "b", "worker", t0);
        note_at(&node, "T", "c", "s-42", t0);
        // By tab on b, by ID on c.
        assert!(replied_at(&node, "T", "b", Some("s-1"), Some("worker"), t0 + 1000));
        assert!(replied_at(&node, "T", "c", Some("s-42"), Some("anything"), t0 + 1000));
        // Another node's session with the same tab, another tab, another of this node's sessions: not replies.
        assert!(!replied_at(&node, "T", "c", Some("s-1"), Some("worker"), t0 + 1000));
        assert!(!replied_at(&node, "T", "b", Some("s-1"), Some("review"), t0 + 1000));
        assert!(!replied_at(&node, "U", "b", Some("s-1"), Some("worker"), t0 + 1000));
        // Past the window: not a reply.
        assert!(!replied_at(&node, "T", "b", Some("s-1"), Some("worker"), t0 + REPLY_WINDOW_MS));
        // A tab reused on b within the window counts (documented): the record is by node and name.
        assert!(replied_at(&node, "T", "b", Some("s-9"), Some("worker"), t0 + 2000));
    }

    #[test]
    fn each_session_keeps_its_newest_sends_and_old_ones_go() {
        let dir = tempfile::tempdir().unwrap();
        let node = Node::for_test(dir.path());
        let t0 = 1_765_000_000_000;
        for i in 0..PER_SESSION + 5 {
            note_at(&node, "T", "b", &format!("s-{i}"), t0 + i as i64);
        }
        assert!(!replied_at(&node, "T", "b", Some("s-0"), None, t0 + 1000), "the oldest went");
        assert!(replied_at(&node, "T", "b", Some(&format!("s-{}", PER_SESSION + 4)), None, t0 + 1000));
        note_at(&node, "U", "b", "x", t0 + REPLY_WINDOW_MS + 1000);
        let kept = load(&node);
        assert!(!kept.contains_key("T"), "pruned past the window");
    }
}
