//! What the plugin keeps on disk (the state directory, mode 700), so a restart loses nothing and repeats nothing:
//!
//! - `events.json` and `sends.json`: Slack messages saved before their envelope is acknowledged, waiting to be
//!   published on a channel or sent to a session. An item leaves only once the node answers that it was taken. Two
//!   queues, so a session that's away doesn't hold up an alerts channel.
//! - `position.json`: each channel's newest message seen (to fill a gap after the connection was down), the keys of
//!   messages already sent to sessions (sends have no dedupe of their own), and the DM conversations that wrote to the
//!   bot (the tool may answer in them).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Items kept per queue at most; past this the oldest go, with an error.
pub const QUEUE_MAX: usize = 5_000;
/// Keys of messages sent to sessions remembered, to drop a repeat.
const SENT_MAX: usize = 5_000;
/// DM conversations remembered.
const DMS_MAX: usize = 2_000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum Target {
    /// Published as an event on this Fleetlayer channel.
    Channel { channel: String },
    /// Sent to this session as a message; `route` names it for the policy (`service:slack/<route>`).
    Session { session: String, route: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    /// `slack:<conversation>:<ts>`: the same message read twice (a retry, a backfill) has the same key.
    pub key: String,
    pub target: Target,
    /// The Slack message event as it arrived (`channel`, `user`, `text`, `ts`, `thread_ts`, `bot_id`…).
    pub message: Value,
    /// When it was saved.
    pub since: Timestamp,
    /// The last reason it wasn't taken.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub struct Queue {
    path: PathBuf,
    items: Vec<Item>,
}

impl Queue {
    pub fn load(dir: &Path, name: &str) -> Queue {
        let path = dir.join(name);
        let items = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Queue { path, items }
    }

    fn save(&self) {
        if let Err(e) = write_private(&self.path, &serde_json::to_vec(&self.items).expect("items serialise")) {
            tracing::error!(error = %e, path = %self.path.display(), "saving a queue");
        }
    }

    /// Add items (one with the key and target of one waiting is dropped) and save. Answers how many were new.
    pub fn push(&mut self, items: Vec<Item>) -> usize {
        let mut added = 0;
        for i in items {
            if self.items.iter().any(|w| w.key == i.key && w.target == i.target) {
                continue;
            }
            self.items.push(i);
            added += 1;
        }
        if self.items.len() > QUEUE_MAX {
            let drop = self.items.len() - QUEUE_MAX;
            tracing::error!(dropped = drop, path = %self.path.display(), "a queue is full: dropping the oldest");
            self.items.drain(..drop);
        }
        if added > 0 {
            self.save();
        }
        added
    }

    pub fn first(&self) -> Option<&Item> {
        self.items.first()
    }

    /// The first item was taken (or given up on): remove it.
    pub fn pop(&mut self) {
        if !self.items.is_empty() {
            self.items.remove(0);
            self.save();
        }
    }

    /// Note why the first item wasn't taken, kept for the status.
    pub fn note(&mut self, error: &str) {
        if let Some(i) = self.items.first_mut()
            && i.error.as_deref() != Some(error)
        {
            i.error = Some(error.to_string());
            self.save();
        }
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Position {
    /// Each conversation's newest message `ts` seen, by conversation ID.
    #[serde(default)]
    pub newest: BTreeMap<String, String>,
    /// Keys of messages already queued for a session, newest last.
    #[serde(default)]
    pub sent: VecDeque<String>,
    /// DM conversations that wrote to the bot.
    #[serde(default)]
    pub dms: BTreeSet<String>,
}

impl Position {
    pub fn load(dir: &Path) -> Position {
        std::fs::read(dir.join("position.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self, dir: &Path) {
        let bytes = serde_json::to_vec(self).expect("positions serialise");
        if let Err(e) = write_private(&dir.join("position.json"), &bytes) {
            tracing::error!(error = %e, "saving position.json");
        }
    }

    /// Remember that `ts` was seen in `conv`, if it's newer than what was.
    pub fn saw(&mut self, conv: &str, ts: &str) {
        let newer = self.newest.get(conv).is_none_or(|old| ts_cmp(ts, old).is_gt());
        if newer {
            self.newest.insert(conv.to_string(), ts.to_string());
        }
    }

    /// Whether `key` was already queued for a session; remembers it when it wasn't.
    pub fn first_send(&mut self, key: &str) -> bool {
        if self.sent.iter().any(|k| k == key) {
            return false;
        }
        self.sent.push_back(key.to_string());
        while self.sent.len() > SENT_MAX {
            self.sent.pop_front();
        }
        true
    }

    pub fn add_dm(&mut self, conv: &str) {
        if self.dms.len() < DMS_MAX || self.dms.contains(conv) {
            self.dms.insert(conv.to_string());
        }
    }
}

/// Slack's `ts` values (`1700000000.000100`) in time order. They're decimal strings: compare as numbers.
pub fn ts_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let split = |s: &str| {
        let (sec, frac) = s.split_once('.').unwrap_or((s, ""));
        (sec.parse::<u64>().unwrap_or(0), format!("{frac:0<6}"))
    };
    split(a).cmp(&split(b))
}

pub fn private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Write a file only this user can read, in one rename.
pub fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(ts: &str, target: Target) -> Item {
        Item {
            key: format!("slack:C1:{ts}"),
            target,
            message: json!({"ts": ts, "text": "disk full"}),
            since: Timestamp::now(),
            error: None,
        }
    }

    #[test]
    fn a_queue_keeps_what_wasnt_taken_across_a_restart_once_each() {
        let dir = tempfile::tempdir().unwrap();
        let ch = Target::Channel { channel: "alerts".into() };
        let mut q = Queue::load(dir.path(), "events.json");
        assert_eq!(q.push(vec![item("1.1", ch.clone()), item("1.1", ch.clone()), item("1.2", ch.clone())]), 2);
        assert_eq!(q.push(vec![item("1.2", ch.clone())]), 0, "a repeat is dropped");
        q.note("not linked");
        let mut q = Queue::load(dir.path(), "events.json");
        assert_eq!(q.len(), 2, "kept on disk");
        assert_eq!(q.first().unwrap().error.as_deref(), Some("not linked"));
        q.pop();
        let q = Queue::load(dir.path(), "events.json");
        assert_eq!(q.first().unwrap().key, "slack:C1:1.2");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join("events.json")).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0);
        }
    }

    #[test]
    fn the_same_message_may_go_to_a_channel_and_a_session() {
        let dir = tempfile::tempdir().unwrap();
        let mut q = Queue::load(dir.path(), "x.json");
        let n = q.push(vec![
            item("1.1", Target::Channel { channel: "a".into() }),
            item("1.1", Target::Session { session: "s@n".into(), route: "C1".into() }),
        ]);
        assert_eq!(n, 2);
    }

    #[test]
    fn positions_move_only_forward_and_sends_happen_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = Position::load(dir.path());
        p.saw("C1", "1700000000.000200");
        p.saw("C1", "1700000000.000100");
        p.saw("C1", "999999999.999999");
        assert_eq!(p.newest["C1"], "1700000000.000200");
        p.saw("C1", "1700000001.1");
        assert_eq!(p.newest["C1"], "1700000001.1");
        assert!(p.first_send("k1"));
        assert!(!p.first_send("k1"));
        p.add_dm("D0123ABCDEF");
        p.save(dir.path());
        assert_eq!(Position::load(dir.path()), p);
    }

    #[test]
    fn ts_values_compare_as_times() {
        use std::cmp::Ordering::*;
        assert_eq!(ts_cmp("10.5", "9.9"), Greater);
        assert_eq!(ts_cmp("1700000000.000100", "1700000000.0001"), Equal);
        assert_eq!(ts_cmp("1700000000.000099", "1700000000.0001"), Less);
    }
}
