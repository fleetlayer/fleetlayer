//! The messages Claude Code has queued while it works, read from its transcript.
//!
//! When the person types ahead (or a say goes in) while Claude Code is working, it queues the message and writes a
//! `queue-operation` line to the session's transcript: `enqueue` with the text, then `dequeue` when a turn starts with
//! it, or `remove` (with the text and a reason, such as `absorbed_mid_turn` when Claude takes it in at the next tool
//! result). Replaying those lines gives the queue as it stands. Claude Code queues its own items there too (a task's
//! notification, another session's message): those are wrapped in a tag, have no text, or both, and aren't the
//! person's, so they hold their place in the order but aren't reported.
//!
//! Each running session's transcript is followed from where it was last read, every second; a change to the person's
//! queued messages goes to the node as `meta.queued`. A turn that starts with a queued message's text (a `user` line)
//! takes it off too, which puts right a queue whose first read began after one of its `enqueue` lines.

use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, Read, Seek, SeekFrom};
use std::path::PathBuf;

use fleetlayer_protocol::ext::QueuedMessage;
use jiff::Timestamp;
use serde_json::Value;

/// How far back the first read of a transcript looks for queue lines.
const FIRST_READ: u64 = 4 << 20;
/// The most items kept: a queue longer than this is a transcript this misreads, not a person typing ahead.
const MOST: usize = 100;
/// The most read from one transcript in one go.
const READ_MAX: u64 = 8 << 20;

#[derive(Debug, Clone, PartialEq)]
struct Item {
    text: Option<String>,
    at: Timestamp,
}

/// One session's queue, as its transcript's queue lines left it.
#[derive(Debug, Default)]
pub struct Queue {
    items: VecDeque<Item>,
}

impl Queue {
    /// One transcript line (already parsed); anything but a queue line or a person's prompt is ignored.
    pub fn apply(&mut self, line: &Value) {
        if line.get("type").and_then(Value::as_str) == Some("user") {
            // A turn that starts with a queued message: it's been taken, whatever the queue lines said.
            if let Some(t) = line.pointer("/message/content").and_then(content_text)
                && let Some(i) = self.items.iter().position(|x| x.text.as_deref() == Some(t.as_str()))
            {
                self.items.remove(i);
            }
            return;
        }
        if line.get("type").and_then(Value::as_str) != Some("queue-operation") {
            return;
        }
        let text = line.get("content").and_then(content_text);
        let at = line.get("timestamp").and_then(Value::as_str).and_then(|t| t.parse().ok()).unwrap_or_default();
        match line.get("operation").and_then(Value::as_str) {
            Some("enqueue") => {
                self.items.push_back(Item { text, at });
                while self.items.len() > MOST {
                    self.items.pop_front();
                }
            }
            Some("dequeue") => {
                self.items.pop_front();
            }
            Some("remove") => {
                let i = match &text {
                    Some(t) => self.items.iter().position(|x| x.text.as_deref() == Some(t)),
                    None => (!self.items.is_empty()).then_some(0),
                };
                if let Some(i) = i {
                    self.items.remove(i);
                }
            }
            _ => {}
        }
    }

    /// Forget what was queued before `start`: an earlier process's queue, which a new one never takes over.
    pub fn since(&mut self, start: Timestamp) {
        self.items.retain(|i| i.at >= start);
    }

    /// The person's queued messages, oldest first.
    pub fn shown(&self) -> Vec<QueuedMessage> {
        self.items
            .iter()
            .filter_map(|i| {
                let t = i.text.as_deref()?.trim();
                (!t.is_empty() && !claude_codes_own(t)).then(|| QueuedMessage {
                    text: t.to_string(),
                    at: i.at,
                    from: None,
                })
            })
            .collect()
    }
}

/// Whether a queued item is one Claude Code queues itself (a task's notification, another session's message, a
/// command's output), wrapped in one of its own tags, rather than something a person typed.
fn claude_codes_own(text: &str) -> bool {
    let Some(rest) = text.strip_prefix('<') else { return false };
    let tag: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    const OWN: &[&str] = &[
        "task-notification",
        "cross-session-message",
        "teammate-message",
        "system-reminder",
        "user-prompt-submit-hook",
        "channel-message",
    ];
    const PREFIXES: &[&str] = &["command-", "local-command-", "bash-"];
    OWN.contains(&tag.as_str()) || PREFIXES.iter().any(|p| tag.starts_with(p))
}

/// A queue line's `content`: text, or a list of blocks whose text parts are joined.
fn content_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Array(blocks) => {
            let parts: Vec<&str> = blocks
                .iter()
                .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect();
            (!parts.is_empty()).then(|| parts.join("\n"))
        }
        _ => None,
    }
}

/// A session's transcript as followed so far.
#[derive(Debug, Default)]
struct Followed {
    path: Option<PathBuf>,
    /// Where the next read starts.
    offset: u64,
    queue: Queue,
    /// What was last reported.
    reported: Option<Vec<QueuedMessage>>,
    /// Inside a line too long to read: skipped up to its end.
    skipping: bool,
}

/// Every running session's queue.
#[derive(Debug, Default)]
pub struct Follower {
    sessions: BTreeMap<String, Followed>,
}

impl Follower {
    /// Read what's new in each running session's transcript (`(session ID, process start)`; `find` finds a
    /// session's transcript, asked until it's found), forget sessions no longer running, and answer the sessions whose
    /// queued messages changed, with them.
    pub fn poll(
        &mut self,
        running: &[(String, Option<Timestamp>)],
        find: impl Fn(&str) -> Option<PathBuf>,
    ) -> Vec<(String, Vec<QueuedMessage>)> {
        self.sessions.retain(|id, _| running.iter().any(|(r, _)| r == id));
        let mut changed = vec![];
        for (id, started) in running {
            let f = self.sessions.entry(id.clone()).or_default();
            if f.path.is_none() {
                f.path = find(id);
            }
            let Some(p) = f.path.clone() else { continue };
            if let Err(e) = read_new(&p, f) {
                tracing::debug!("reading {} for its queue: {e}", p.display());
                continue;
            }
            if let Some(s) = started {
                f.queue.since(*s);
            }
            let now = f.queue.shown();
            if f.reported.as_ref() != Some(&now) {
                f.reported = Some(now.clone());
                changed.push((id.clone(), now));
            }
        }
        changed
    }

    /// A session's queued messages as last reported.
    #[cfg(test)]
    pub fn get(&self, id: &str) -> Option<Vec<QueuedMessage>> {
        self.sessions.get(id).and_then(|f| f.reported.clone())
    }

    /// Every running session's queued messages as last reported.
    pub fn all(&self) -> std::collections::HashMap<String, Vec<QueuedMessage>> {
        self.sessions.iter().filter_map(|(id, f)| Some((id.clone(), f.reported.clone()?))).collect()
    }
}

/// Apply the transcript's new complete lines to its queue. The first read starts a little before its end, at a line's
/// start; a file that got shorter is read again from its start.
fn read_new(path: &PathBuf, f: &mut Followed) -> std::io::Result<()> {
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    let first = f.reported.is_none() && f.offset == 0;
    if len < f.offset {
        f.offset = 0;
        f.queue = Queue::default();
    }
    if first {
        f.offset = len.saturating_sub(FIRST_READ);
    }
    if len == f.offset {
        return Ok(());
    }
    file.seek(SeekFrom::Start(f.offset))?;
    let mut r = std::io::BufReader::new(file.take(READ_MAX));
    let mut at = f.offset;
    // Starting inside a line: skip to the next one.
    if first && f.offset > 0 {
        let mut skip = Vec::new();
        at += r.read_until(b'\n', &mut skip)? as u64;
    }
    let start = at;
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = r.read_until(b'\n', &mut line)?;
        let whole = line.last() == Some(&b'\n');
        // The rest of a line too long to read: dropped up to its end, or wholly while it hasn't ended in this read.
        if f.skipping {
            at += n as u64;
            if whole {
                f.skipping = false;
                continue;
            }
            break;
        }
        // Only whole lines: one still being written is read next time. One that fills a whole read can't be a queue
        // line worth reading: skip it, or it would hold the transcript up for good.
        if n == 0 || !whole {
            if at == start && n > 0 && n as u64 >= READ_MAX - (start - f.offset) {
                at += n as u64;
                f.skipping = true;
            }
            break;
        }
        at += n as u64;
        // Most lines are neither queue lines nor a person's prompt: skip them without parsing.
        let has = |needle: &[u8]| line.windows(needle.len()).any(|w| w == needle);
        let prompt = has(b"\"type\":\"user\"") && !has(b"\"tool_result\"");
        if (has(b"\"queue-operation\"") || prompt)
            && let Ok(v) = serde_json::from_slice::<Value>(&line)
        {
            f.queue.apply(&v);
        }
    }
    f.offset = at;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn op(operation: &str, content: Option<&str>, at: &str) -> Value {
        let mut v = json!({"type": "queue-operation", "operation": operation, "timestamp": at, "sessionId": "s"});
        if let Some(c) = content {
            v["content"] = json!(c);
        }
        v
    }

    fn texts(q: &Queue) -> Vec<String> {
        q.shown().into_iter().map(|m| m.text).collect()
    }

    #[test]
    fn the_queue_follows_enqueue_dequeue_and_remove_and_shows_only_the_persons_messages() {
        let mut q = Queue::default();
        // As seen in real transcripts: a notification queued without text, then the person typing ahead twice.
        q.apply(&op("enqueue", None, "2026-11-30T02:00:00Z"));
        q.apply(&op("enqueue", Some("the sheen is too fast"), "2026-11-30T02:00:01Z"));
        q.apply(&op("enqueue", Some("<task-notification>\n<task-id>b1</task-id>"), "2026-11-30T02:00:02Z"));
        q.apply(&op("enqueue", Some("the send button is too small"), "2026-11-30T02:00:03Z"));
        assert_eq!(texts(&q), ["the sheen is too fast", "the send button is too small"]);
        // The first item (the notification) is taken.
        q.apply(&op("dequeue", None, "2026-11-30T02:00:04Z"));
        assert_eq!(texts(&q).len(), 2);
        // Claude takes the second message in at a tool result.
        let mut absorbed = op("remove", Some("the send button is too small"), "2026-11-30T02:00:05Z");
        absorbed["reason"] = json!("absorbed_mid_turn");
        q.apply(&absorbed);
        assert_eq!(texts(&q), ["the sheen is too fast"]);
        // Then a turn starts with the first one.
        q.apply(&op("dequeue", None, "2026-11-30T02:00:06Z"));
        q.apply(&op("dequeue", None, "2026-11-30T02:00:06Z"));
        assert!(q.shown().is_empty());
        q.apply(&op("dequeue", None, "2026-11-30T02:00:07Z"));
        assert!(q.shown().is_empty(), "a dequeue of nothing is nothing");
        // Lines that aren't queue lines don't count.
        q.apply(&json!({"type": "user", "message": {"content": "hi"}}));
        assert!(q.shown().is_empty());
    }

    #[test]
    fn only_claude_codes_own_tags_are_hidden_and_a_turn_takes_its_message() {
        let mut q = Queue::default();
        q.apply(&op("enqueue", Some("<div> is misaligned on the login page"), "2026-11-30T02:00:00Z"));
        q.apply(&op("enqueue", Some("<local-command-stdout>ok</local-command-stdout>"), "2026-11-30T02:00:01Z"));
        q.apply(&op("enqueue", Some("<cross-session-message from-name=\"x\">hi"), "2026-11-30T02:00:02Z"));
        q.apply(&op("enqueue", Some("ship it"), "2026-11-30T02:00:03Z"));
        assert_eq!(texts(&q), ["<div> is misaligned on the login page", "ship it"]);
        // A first read that missed the enqueue of what's dequeued: the turn's own prompt puts it right.
        q.apply(&json!({"type": "user", "message": {"content": "ship it"}}));
        assert_eq!(texts(&q), ["<div> is misaligned on the login page"]);
        q.apply(&json!({"type": "user", "message": {"content": [{"type": "text", "text": "<div> is misaligned on the login page"}]}}));
        assert!(q.shown().is_empty());
    }

    #[test]
    fn a_line_too_long_to_read_is_skipped_not_stuck_on() {
        use std::io::Write;
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("s.jsonl");
        let mut file = std::fs::File::create(&path).unwrap();
        writeln!(file, "{}", json!({"type": "user", "message": {"content": "start"}})).unwrap();
        file.flush().unwrap();
        let mut f = Follower::default();
        let running = vec![("s".to_string(), None)];
        let find = |_: &str| Some(path.clone());
        f.poll(&running, find);
        // A tool result bigger than one read, then a queued message.
        let big = "x".repeat((READ_MAX + READ_MAX / 2) as usize);
        writeln!(file, "{}", json!({"type": "user", "message": {"content": big}})).unwrap();
        writeln!(file, "{}", op("enqueue", Some("after the big one"), "2026-11-30T02:00:01Z")).unwrap();
        file.flush().unwrap();
        let mut got = vec![];
        for _ in 0..4 {
            got.extend(f.poll(&running, find));
        }
        assert_eq!(got.last().unwrap().1[0].text, "after the big one");
    }

    #[test]
    fn a_new_process_doesnt_take_over_an_earlier_queue() {
        let mut q = Queue::default();
        q.apply(&op("enqueue", Some("left over"), "2026-11-30T01:00:00Z"));
        q.apply(&op("enqueue", Some("new"), "2026-11-30T03:00:00Z"));
        q.since("2026-11-30T02:00:00Z".parse().unwrap());
        assert_eq!(texts(&q), ["new"]);
    }

    #[test]
    fn a_transcript_is_followed_line_by_line_and_reports_only_changes() {
        use std::io::Write;
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("s.jsonl");
        let mut file = std::fs::File::create(&path).unwrap();
        writeln!(file, "{}", json!({"type": "user", "message": {"content": "start"}})).unwrap();
        let mut f = Follower::default();
        let running = vec![("s".to_string(), None)];
        let find = |_: &str| Some(path.clone());
        assert_eq!(f.poll(&running, find), vec![("s".to_string(), vec![])], "first report: nothing queued");
        assert!(f.poll(&running, find).is_empty());
        writeln!(file, "{}", op("enqueue", Some("look at the login page"), "2026-11-30T02:00:01Z")).unwrap();
        // Half a line: not read yet.
        write!(file, "{{\"type\":\"queue-operation\",\"operation\":\"deq").unwrap();
        file.flush().unwrap();
        let got = f.poll(&running, find);
        assert_eq!(got[0].1[0].text, "look at the login page");
        writeln!(file, "ueue\",\"timestamp\":\"2026-11-30T02:00:02Z\"}}").unwrap();
        file.flush().unwrap();
        assert_eq!(f.poll(&running, find), vec![("s".to_string(), vec![])]);
        assert_eq!(f.get("s"), Some(vec![]));
        // A session no longer running is forgotten.
        assert!(f.poll(&[], find).is_empty());
        assert_eq!(f.get("s"), None);
    }
}
