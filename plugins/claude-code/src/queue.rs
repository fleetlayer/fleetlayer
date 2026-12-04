//! The messages Claude Code has queued while it works, read from its transcript.
//!
//! When the person types ahead (or a say goes in) while Claude Code is working, it queues the message and writes a
//! `queue-operation` line to the session's transcript: `enqueue` with the text, then `dequeue` when a turn starts with
//! it, `remove` (with the text and a reason, such as `absorbed_mid_turn` when Claude takes it in at the next tool
//! result), or `popAll` (one per message, with its text) when Up takes them back into the input box. Replaying those lines gives the queue as it stands. Claude Code queues its own items there too (a task's
//! notification, another session's message): those are wrapped in a tag, have no text, or both, and aren't the
//! person's, so they hold their place in the order but aren't reported.
//!
//! Each running session's transcript is followed from where it was last read, every second; a change to the person's
//! queued messages goes to the node as `meta.queued`. A turn that starts with a queued message's text (a `user` line)
//! takes it off too, which puts right a queue whose first read began after one of its `enqueue` lines.

use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, Read, Seek, SeekFrom};
use std::path::PathBuf;

use fleetlayer_protocol::ext::{QueuePopped, QueueReport, QueuedMessage};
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
    /// The latest messages Up took back into the input box (a run of `popAll` lines), with the first one's time.
    popped: Option<QueuePopped>,
    /// Whether the last queue line was a `popAll` (the next one belongs to the same run).
    popping: bool,
}

impl Queue {
    /// One transcript line (already parsed); anything but a queue line or a person's prompt is ignored.
    pub fn apply(&mut self, line: &Value) {
        let pop = line.get("operation").and_then(Value::as_str) == Some("popAll");
        if pop {
            let text = line.get("content").and_then(content_text).unwrap_or_default();
            let at = line.get("timestamp").and_then(Value::as_str).and_then(|t| t.parse().ok()).unwrap_or_default();
            match self.popped.as_mut().filter(|_| self.popping) {
                Some(p) => p.texts.push(text),
                None => self.popped = Some(QueuePopped { at, texts: vec![text] }),
            }
        }
        self.popping = pop;
        // A turn that starts with a queued message (a user line), or one taken in mid-turn (a `queued_command`
        // attachment): it's been taken, whatever the queue lines said.
        let taken = match line.get("type").and_then(Value::as_str) {
            Some("user") => Some(line.pointer("/message/content")),
            Some("attachment")
                if line.pointer("/attachment/type").and_then(Value::as_str) == Some("queued_command") =>
            {
                Some(line.pointer("/attachment/prompt"))
            }
            _ => None,
        };
        if let Some(content) = taken {
            if let Some(t) = content.and_then(content_text)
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
            // `popAll`: the person pressed Up and the queued messages went back into the input box, one line each
            // (seen on Claude Code 2.1.332). Only the items named go: anything else stays queued.
            Some("remove" | "popAll") => {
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

    /// The queue for the node alone: the person's messages exactly as queued, how many of Claude Code's own items wait
    /// beside them, and the latest messages Up took back into the box.
    pub fn report(&self) -> QueueReport {
        let mine = |i: &Item| i.text.as_deref().is_some_and(|t| !t.trim().is_empty() && !claude_codes_own(t.trim()));
        QueueReport {
            queued: self
                .items
                .iter()
                .filter(|i| mine(i))
                .map(|i| QueuedMessage {
                    text: i.text.clone().unwrap_or_default(),
                    at: i.at,
                    from: None,
                    message_id: None,
                })
                .collect(),
            hidden: self.items.iter().filter(|i| !mine(i)).count() as u32,
            popped: self.popped.clone(),
        }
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
                    message_id: None,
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

/// Whether a transcript line is a user record carrying the result of tool call `call`.
fn result_of(line: &[u8], call: &str) -> bool {
    let Ok(v) = serde_json::from_slice::<Value>(line) else { return false };
    v.get("type").and_then(Value::as_str) == Some("user")
        && v.pointer("/message/content").and_then(Value::as_array).is_some_and(|blocks| {
            blocks.iter().any(|b| {
                b.get("type").and_then(Value::as_str) == Some("tool_result")
                    && b.get("tool_use_id").and_then(Value::as_str) == Some(call)
            })
        })
}

/// The new whole lines of subagent `agent`'s transcript, for its tool calls and their results (a subagent's transcript
/// holds no queue). A first read starts near its end, as for a session's.
fn read_agent(path: &PathBuf, agent: &str, f: &mut Followed) -> std::io::Result<()> {
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    let known = f.agents.get(agent).copied();
    // Results in a transcript's first read were there before anything was asked of it: they count as before any
    // prompt, or an earlier identical call already answered could be taken for the one now asking.
    let seen = if known.is_some() { Timestamp::now() } else { Timestamp::UNIX_EPOCH };
    let (offset, mut skipping) = match known {
        Some((o, skipping)) if o <= len => (o, skipping),
        // A first read starts near the end, inside a line unless at the very start.
        _ => {
            let o = len.saturating_sub(FIRST_READ);
            (o, o > 0)
        }
    };
    if offset == len {
        f.agents.insert(agent.to_string(), (offset, skipping));
        return Ok(());
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut buf = Vec::new();
    file.take(READ_MAX).read_to_end(&mut buf)?;
    let mut start = 0;
    // The rest of a line too long to read (or one a first read began inside): dropped up to its end.
    if skipping {
        match buf.iter().position(|&c| c == b'\n') {
            Some(i) => {
                start = i + 1;
                skipping = false;
            }
            None => {
                f.agents.insert(agent.to_string(), (offset + buf.len() as u64, true));
                return Ok(());
            }
        }
    }
    // Only whole lines. One that fills a whole read is skipped, or it would hold the transcript up for good.
    let end = match buf[start..].iter().rposition(|&c| c == b'\n') {
        Some(i) => start + i + 1,
        // A line that fills a whole read from its start: too long, skipped.
        None if buf.len() as u64 >= READ_MAX && start == 0 => {
            f.agents.insert(agent.to_string(), (offset + buf.len() as u64, true));
            return Ok(());
        }
        // A line that began after a skipped one and runs past this read: read whole from its start next time.
        None => start,
    };
    for line in buf[start..end].split(|&c| c == b'\n').filter(|l| !l.is_empty()) {
        let has = |needle: &[u8]| line.windows(needle.len()).any(|w| w == needle);
        if has(b"\"type\":\"assistant\"") && has(b"\"tool_use\"") && line.len() <= CALL_LINE_MAX {
            note_calls(f, line);
        }
        if has(b"\"tool_result\"") {
            note_results(f, line, seen);
        }
    }
    f.agents.insert(agent.to_string(), (offset + end as u64, skipping));
    Ok(())
}

/// When the result of tool call `call` was read, if it was.
fn result_seen(f: &Followed, call: &str) -> Option<Timestamp> {
    f.results.iter().rev().find(|(r, _)| r == call).map(|(_, at)| *at)
}

/// The tool calls in an assistant line, kept as the session's latest.
fn note_calls(f: &mut Followed, line: &[u8]) {
    let Ok(v) = serde_json::from_slice::<Value>(line) else { return };
    let Some(blocks) = v.pointer("/message/content").and_then(Value::as_array) else { return };
    for b in blocks.iter().filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_use")) {
        if let (Some(id), Some(name)) = (b.get("id").and_then(Value::as_str), b.get("name").and_then(Value::as_str)) {
            f.calls.push_back((id.to_string(), name.to_string(), b.get("input").cloned().unwrap_or(Value::Null)));
            while f.calls.len() > CALLS_KEPT {
                f.calls.pop_front();
            }
        }
    }
}

/// The tool calls a user line carries results for (`"tool_use_id":"toolu_…"`), found without parsing the line: a
/// tool result can be large. Inside a result's own text the quotes are escaped, so they don't match.
fn note_results(f: &mut Followed, line: &[u8], seen: Timestamp) {
    const KEY: &[u8] = b"\"tool_use_id\":\"";
    let mut rest = line;
    while let Some(i) = rest.windows(KEY.len()).position(|w| w == KEY) {
        rest = &rest[i + KEY.len()..];
        let end = rest.iter().position(|&c| c == b'"').unwrap_or(0);
        if let Ok(id) = std::str::from_utf8(&rest[..end])
            && id.starts_with("toolu_")
        {
            f.results.push_back((id.to_string(), seen));
            while f.results.len() > CALLS_KEPT * 2 {
                f.results.pop_front();
            }
        }
        rest = &rest[end..];
    }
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
    /// The prompt tool call being watched for (`toolu_…`), and whether its result has been seen.
    watch: Option<String>,
    answered: bool,
    /// The latest tool calls the agent made (`toolu_…`, tool, input), newest last, for a permission prompt whose hook
    /// doesn't name its call (Claude Code's PermissionRequest has no `tool_use_id`, seen on 2.1.332).
    calls: VecDeque<(String, String, Value)>,
    /// The latest tool calls that have their result, with when the follower read it.
    results: VecDeque<(String, Timestamp)>,
    /// Subagents' transcripts read for a prompt one of them raised: where the next read of each starts, and whether
    /// it's inside a line too long to read.
    agents: BTreeMap<String, (u64, bool)>,
}

/// How many subagents' read positions are kept per session.
const AGENTS_KEPT: usize = 16;
/// How many recent tool calls, and results, are kept per session.
const CALLS_KEPT: usize = 32;
/// An assistant line longer than this isn't read for its tool calls (a huge file written): its prompt keeps a made-up
/// id, as before.
const CALL_LINE_MAX: usize = 1 << 20;

/// What a poll found: the sessions whose queued messages changed, with them; the sessions whose watched prompt tool
/// call has its result, with the call; and the permission prompts matched to their tool call ([`Matched`]).
pub type Polled = (Vec<(String, Vec<QueuedMessage>)>, Vec<(String, String)>, Vec<Matched>);

/// A permission prompt to match to its tool call, per session: the tool's name and input as the hook gave them, the
/// prompt's id and when it was raised, and the calls a hook said finished before that (never this prompt's).
pub type Unmatched = std::collections::HashMap<String, (String, Value, String, Timestamp, Vec<String>)>;

/// A permission prompt matched to its tool call: the session, the call, whether its result is in already (read after
/// the prompt was raised), and the prompt's id, so only that same prompt takes it.
#[derive(Debug, Clone, PartialEq)]
pub struct Matched {
    pub session: String,
    pub call: String,
    pub done: bool,
    pub prompt: String,
}

/// Every running session's queue.
#[derive(Debug, Default)]
pub struct Follower {
    sessions: BTreeMap<String, Followed>,
}

impl Follower {
    #[cfg(test)]
    /// Read what's new in each running session's transcript (`(session ID, process start)`; `find` finds a
    /// session's transcript, asked until it's found), forget sessions no longer running, and answer the sessions whose
    /// queued messages changed, with them.
    pub fn poll(
        &mut self,
        running: &[(String, Option<Timestamp>)],
        find: impl Fn(&str) -> Option<PathBuf>,
    ) -> Vec<(String, Vec<QueuedMessage>)> {
        let none = std::collections::HashMap::new();
        self.poll_watching(running, find, &none, &Unmatched::new(), &none).0
    }

    /// [`Follower::poll`], also watching for the result of each session's prompt tool call in `watch` (session ID to
    /// `toolu_…`): answers the sessions whose watched call has its result now, with the call.
    pub fn poll_watching(
        &mut self,
        running: &[(String, Option<Timestamp>)],
        find: impl Fn(&str) -> Option<PathBuf>,
        watch: &std::collections::HashMap<String, String>,
        unmatched: &Unmatched,
        agents: &std::collections::HashMap<String, String>,
    ) -> Polled {
        self.sessions.retain(|id, _| running.iter().any(|(r, _)| r == id));
        let mut changed = vec![];
        let mut answered = vec![];
        let mut matched = vec![];
        for (id, started) in running {
            let f = self.sessions.entry(id.clone()).or_default();
            if f.path.is_none() {
                f.path = find(id);
            }
            let w = watch.get(id).cloned();
            if f.watch != w {
                f.watch = w;
                f.answered = false;
            }
            let Some(p) = f.path.clone() else { continue };
            if let Err(e) = read_new(&p, f) {
                tracing::debug!("reading {} for its queue: {e}", p.display());
                continue;
            }
            if let Some(s) = started {
                f.queue.since(*s);
            }
            // A prompt a subagent raised: its call and result are in the subagent's own transcript, followed while
            // its prompt waits. Where each was read to is kept (a later prompt then reads only what's new, never
            // old results again), for the latest few.
            if f.agents.len() > AGENTS_KEPT {
                let keep = agents.get(id).cloned();
                f.agents.retain(|a, _| Some(a) == keep.as_ref());
            }
            if let Some(agent) = agents.get(id) {
                let file = p.with_extension("").join("subagents").join(format!("agent-{agent}.jsonl"));
                if let Err(e) = read_agent(&file, agent, f) {
                    tracing::debug!("reading {} for its tool calls: {e}", file.display());
                }
                if f.watch.as_ref().is_some_and(|w| result_seen(f, w).is_some()) {
                    f.answered = true;
                }
            }
            // The latest call of that tool with that very input, leaving out any whose result was read before the
            // prompt was raised: an earlier identical call (the new one's line may not be written yet). With none,
            // the next poll tries again.
            if let Some((name, input, prompt, at, finished)) = unmatched.get(id)
                && let Some((call, _, _)) = f.calls.iter().rev().find(|(c, n, i)| {
                    n == name && i == input && !finished.contains(c) && result_seen(f, c).is_none_or(|seen| seen >= *at)
                })
            {
                let done = result_seen(f, call).is_some();
                matched.push(Matched { session: id.clone(), call: call.clone(), done, prompt: prompt.clone() });
            }
            if f.answered
                && let Some(call) = f.watch.clone()
            {
                answered.push((id.clone(), call));
                f.answered = false;
                f.watch = None;
            }
            let now = f.queue.shown();
            if f.reported.as_ref() != Some(&now) {
                f.reported = Some(now.clone());
                changed.push((id.clone(), now));
            }
        }
        (changed, answered, matched)
    }

    /// A session's queued messages as last reported.
    #[cfg(test)]
    pub fn get(&self, id: &str) -> Option<Vec<QueuedMessage>> {
        self.sessions.get(id).and_then(|f| f.reported.clone())
    }

    /// Every running session's queue, for the node alone ([`Queue::report`]).
    pub fn reports(&self) -> std::collections::HashMap<String, QueueReport> {
        self.sessions.iter().map(|(id, f)| (id.clone(), f.queue.report())).collect()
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
        f.calls.clear();
        f.results.clear();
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
        // The result of the watched prompt's tool call (answered, or dismissed with Esc: either way it's gone).
        if let Some(call) = &f.watch
            && has(b"\"tool_result\"")
            && has(format!("\"tool_use_id\":\"{call}\"").as_bytes())
            && result_of(&line, call)
        {
            f.answered = true;
        }
        // Tool calls and their results, for permission prompts to match (`calls`, `results`).
        if has(b"\"type\":\"assistant\"") && has(b"\"tool_use\"") && line.len() <= CALL_LINE_MAX {
            note_calls(f, &line);
        }
        if has(b"\"tool_result\"") {
            note_results(f, &line, if first { Timestamp::UNIX_EPOCH } else { Timestamp::now() });
        }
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
    fn up_takes_the_named_messages_back_into_the_box_and_leaves_the_rest() {
        let mut q = Queue::default();
        q.apply(&op("enqueue", Some("queued item 1"), "2026-11-30T11:37:47Z"));
        q.apply(&op("enqueue", Some("<task-notification>\n<task-id>b1</task-id>"), "2026-11-30T11:37:48Z"));
        q.apply(&op("enqueue", Some("queued item 2"), "2026-11-30T11:37:49Z"));
        // As written on 30 Nov 2026 when Up was pressed: one popAll per message, with its text.
        q.apply(&op("popAll", Some("queued item 1"), "2026-11-30T11:37:53Z"));
        q.apply(&op("popAll", Some("queued item 2"), "2026-11-30T11:37:53Z"));
        assert!(q.shown().is_empty());
        assert_eq!(q.items.len(), 1, "an item no popAll named is still queued");
        let r = q.report();
        assert_eq!((r.queued.len(), r.hidden), (0, 1));
        let popped = r.popped.unwrap();
        assert_eq!(popped.texts, ["queued item 1", "queued item 2"]);
        assert_eq!(popped.at, "2026-11-30T11:37:53Z".parse().unwrap());
        // Typed back in, they queue again in order.
        q.apply(&op("enqueue", Some("queued item 2"), "2026-11-30T11:37:55Z"));
        assert_eq!(texts(&q), ["queued item 2"]);
        // A later Up starts a run of its own.
        q.apply(&op("popAll", Some("queued item 2"), "2026-11-30T11:38:10Z"));
        assert_eq!(q.report().popped.unwrap().texts, ["queued item 2"]);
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
        // Taken in mid-turn: Claude Code writes it as a queued_command attachment, never a user line.
        q.apply(&op("enqueue", Some("group them by machine"), "2026-11-30T02:00:04Z"));
        q.apply(&json!({"type": "attachment", "attachment": {"type": "queued_command", "origin": {"kind": "human"},
            "prompt": "group them by machine"}}));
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

    fn call_line(id: &str, cmd: &str) -> Value {
        json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": id, "name": "Bash", "input": {"command": cmd}}]}})
    }

    fn result_line(id: &str) -> Value {
        json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": id, "is_error": true,
            "content": "The user doesn't want to proceed with this tool use."}]}})
    }

    fn unmatched(cmd: &str, at: Timestamp) -> Unmatched {
        Unmatched::from([(
            "s".to_string(),
            ("Bash".to_string(), json!({"command": cmd}), "p-1".to_string(), at, vec![]),
        )])
    }

    fn matched(
        f: &mut Follower,
        path: &std::path::Path,
        u: &Unmatched,
        agents: &std::collections::HashMap<String, String>,
    ) -> Vec<Matched> {
        let running = vec![("s".to_string(), None)];
        let p = path.to_path_buf();
        f.poll_watching(&running, |_| Some(p.clone()), &std::collections::HashMap::new(), u, agents).2
    }

    fn m(call: &str, done: bool) -> Matched {
        Matched { session: "s".into(), call: call.into(), done, prompt: "p-1".into() }
    }

    /// A permission prompt's hook names no tool call: it's the latest call of that tool with that very input in the
    /// transcript, reported with the prompt's id.
    #[test]
    fn a_permission_prompt_is_matched_to_its_tool_call_by_tool_and_input() {
        use std::io::Write;
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("s.jsonl");
        let mut file = std::fs::File::create(&path).unwrap();
        for (id, cmd) in [("toolu_1", "touch x"), ("toolu_2", "ls"), ("toolu_3", "touch x")] {
            writeln!(file, "{}", call_line(id, cmd)).unwrap();
        }
        file.flush().unwrap();
        let mut f = Follower::default();
        let none = std::collections::HashMap::new();
        let at = Timestamp::now();
        assert_eq!(matched(&mut f, &path, &unmatched("touch x", at), &none), [m("toolu_3", false)]);
        assert!(matched(&mut f, &path, &unmatched("rm x", at), &none).is_empty(), "other input: none");
        // Dismissed before the match was taken: its result is in, read after the prompt was raised.
        writeln!(file, "{}", result_line("toolu_3")).unwrap();
        file.flush().unwrap();
        assert_eq!(matched(&mut f, &path, &unmatched("touch x", at), &none), [m("toolu_3", true)]);
    }

    /// The same command ran (and got its result) before; this prompt's own call isn't written yet. The earlier call is
    /// never taken for it (its result was read before the prompt was raised): no match until the new call's line is.
    #[test]
    fn an_earlier_identical_call_with_its_result_is_never_matched() {
        use std::io::Write;
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("s.jsonl");
        let mut file = std::fs::File::create(&path).unwrap();
        writeln!(file, "{}", call_line("toolu_1", "cargo test")).unwrap();
        writeln!(file, "{}", result_line("toolu_1")).unwrap();
        file.flush().unwrap();
        let mut f = Follower::default();
        let none = std::collections::HashMap::new();
        assert!(matched(&mut f, &path, &Unmatched::new(), &none).is_empty(), "read before any prompt");
        std::thread::sleep(std::time::Duration::from_millis(5));
        let at = Timestamp::now();
        assert!(matched(&mut f, &path, &unmatched("cargo test", at), &none).is_empty(), "the old call isn't taken");
        writeln!(file, "{}", call_line("toolu_2", "cargo test")).unwrap();
        file.flush().unwrap();
        assert_eq!(matched(&mut f, &path, &unmatched("cargo test", at), &none), [m("toolu_2", false)]);
    }

    /// A subagent's prompt: its call and result are in the subagent's own transcript, read while the prompt waits;
    /// a file that isn't there yet is read once it is, and a line too long to read is skipped, not stuck on.
    #[test]
    fn a_subagents_prompt_is_followed_in_its_own_transcript() {
        use std::io::Write;
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("s.jsonl");
        std::fs::write(&path, "").unwrap();
        let dir = d.path().join("s").join("subagents");
        let mut f = Follower::default();
        let agents = std::collections::HashMap::from([("s".to_string(), "a1".to_string())]);
        let at = Timestamp::now();
        assert!(matched(&mut f, &path, &unmatched("touch sub.txt", at), &agents).is_empty(), "no file yet");
        std::fs::create_dir_all(&dir).unwrap();
        let mut sub = std::fs::File::create(dir.join("agent-a1.jsonl")).unwrap();
        // A line longer than a whole read, then the call.
        let big = format!("{{\"type\":\"user\",\"content\":\"{}\"}}", "x".repeat(READ_MAX as usize + 10));
        writeln!(sub, "{big}").unwrap();
        writeln!(sub, "{}", call_line("toolu_9", "touch sub.txt")).unwrap();
        sub.flush().unwrap();
        let mut found = vec![];
        for _ in 0..4 {
            found = matched(&mut f, &path, &unmatched("touch sub.txt", at), &agents);
            if !found.is_empty() {
                break;
            }
        }
        assert_eq!(found, [m("toolu_9", false)]);
        // Watched from then on: its result in the subagent's transcript is reported once.
        let running = vec![("s".to_string(), None)];
        let find = |_: &str| Some(path.clone());
        let watch = std::collections::HashMap::from([("s".to_string(), "toolu_9".to_string())]);
        assert!(f.poll_watching(&running, find, &watch, &Unmatched::new(), &agents).1.is_empty());
        writeln!(sub, "{}", result_line("toolu_9")).unwrap();
        sub.flush().unwrap();
        assert_eq!(
            f.poll_watching(&running, find, &watch, &Unmatched::new(), &agents).1,
            [("s".to_string(), "toolu_9".to_string())]
        );
    }

    /// A subagent asks again for a command it already ran (and got approved): the earlier call's result, read on the
    /// first read of its transcript or before, is never taken for the new prompt, even after an earlier prompt of its
    /// went; only the new call is.
    #[test]
    fn a_subagents_earlier_identical_call_is_never_matched() {
        use std::io::Write;
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("s.jsonl");
        std::fs::write(&path, "").unwrap();
        let dir = d.path().join("s").join("subagents");
        std::fs::create_dir_all(&dir).unwrap();
        let mut sub = std::fs::File::create(dir.join("agent-a1.jsonl")).unwrap();
        writeln!(sub, "{}", call_line("toolu_1", "cargo test")).unwrap();
        writeln!(sub, "{}", result_line("toolu_1")).unwrap();
        sub.flush().unwrap();
        let mut f = Follower::default();
        let agents = std::collections::HashMap::from([("s".to_string(), "a1".to_string())]);
        let none = std::collections::HashMap::new();
        // Its first read comes with the prompt: the old result counts as before it.
        let at = Timestamp::now();
        assert!(matched(&mut f, &path, &unmatched("cargo test", at), &agents).is_empty());
        // That prompt goes; a new one for the same command comes, before its call's line is written.
        assert!(matched(&mut f, &path, &Unmatched::new(), &none).is_empty());
        std::thread::sleep(std::time::Duration::from_millis(5));
        let at = Timestamp::now();
        assert!(matched(&mut f, &path, &unmatched("cargo test", at), &agents).is_empty(), "the old call isn't taken");
        writeln!(sub, "{}", call_line("toolu_2", "cargo test")).unwrap();
        sub.flush().unwrap();
        assert_eq!(matched(&mut f, &path, &unmatched("cargo test", at), &agents), [m("toolu_2", false)]);
    }

    /// The race the read timing can't close: a subagent's first prompt is cleared by its PostToolUse before the
    /// follower read the call's result; the next prompt for the same command resumes reading, and that old result
    /// reads as after it. The call is never matched all the same: a hook said it finished before this prompt.
    #[test]
    fn a_subagents_call_finished_before_the_prompt_is_never_matched() {
        use std::io::Write;
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("s.jsonl");
        std::fs::write(&path, "").unwrap();
        let dir = d.path().join("s").join("subagents");
        std::fs::create_dir_all(&dir).unwrap();
        let mut sub = std::fs::File::create(dir.join("agent-a1.jsonl")).unwrap();
        writeln!(sub, "{}", call_line("toolu_1", "cargo test")).unwrap();
        sub.flush().unwrap();
        let mut f = Follower::default();
        let agents = std::collections::HashMap::from([("s".to_string(), "a1".to_string())]);
        let none = std::collections::HashMap::new();
        // Prompt 1, read while it shows: toolu_1's call, no result yet.
        assert_eq!(matched(&mut f, &path, &unmatched("cargo test", Timestamp::now()), &agents), [m("toolu_1", false)]);
        // Cleared by its PostToolUse before the result was read; the subagent's transcript isn't read meanwhile.
        writeln!(sub, "{}", result_line("toolu_1")).unwrap();
        sub.flush().unwrap();
        assert!(matched(&mut f, &path, &Unmatched::new(), &none).is_empty());
        // Prompt 2, same command, raised before toolu_2's line is written: reading resumes and toolu_1's result reads
        // as after it, but the hook said toolu_1 finished before the prompt.
        std::thread::sleep(std::time::Duration::from_millis(5));
        let at = Timestamp::now();
        let mut u = unmatched("cargo test", at);
        u.get_mut("s").unwrap().4 = vec!["toolu_1".to_string()];
        assert!(matched(&mut f, &path, &u, &agents).is_empty(), "toolu_1 finished before this prompt");
        writeln!(sub, "{}", call_line("toolu_2", "cargo test")).unwrap();
        sub.flush().unwrap();
        assert_eq!(matched(&mut f, &path, &u, &agents), [m("toolu_2", false)]);
    }

    /// Through the tracker into the follower: a subagent's earlier identical call finished long before, with more
    /// calls than a short list holds finishing between (parallel subagents), is still never matched to the new prompt.
    #[test]
    fn a_call_finished_before_many_others_is_still_never_matched() {
        use std::io::Write;
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("s.jsonl");
        std::fs::write(&path, "").unwrap();
        let dir = d.path().join("s").join("subagents");
        std::fs::create_dir_all(&dir).unwrap();
        let mut sub = std::fs::File::create(dir.join("agent-a1.jsonl")).unwrap();
        writeln!(sub, "{}", call_line("toolu_1", "cargo test")).unwrap();
        sub.flush().unwrap();
        let mut f = Follower::default();
        let agents = std::collections::HashMap::from([("s".to_string(), "a1".to_string())]);
        let none = std::collections::HashMap::new();
        // toolu_1's call is read; its result is written but not read yet.
        assert!(matched(&mut f, &path, &Unmatched::new(), &agents).is_empty());
        writeln!(sub, "{}", result_line("toolu_1")).unwrap();
        sub.flush().unwrap();
        let mut t = crate::hooks::Tracker::default();
        let post = |id: &str, agent: &str| {
            json!({"session_id": "s", "hook_event_name": "PostToolUse", "tool_name": "Bash",
            "tool_use_id": id, "tool_input": {"command": "x"}, "agent_id": agent})
        };
        t.event(&post("toolu_1", "a1"), Timestamp::now());
        for n in 0..500 {
            t.event(&post(&format!("toolu_other_{n}"), "a2"), Timestamp::now());
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        t.event(
            &json!({"session_id": "s", "hook_event_name": "PermissionRequest", "tool_name": "Bash",
            "tool_input": {"command": "cargo test"}, "agent_id": "a1"}),
            Timestamp::now(),
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
        let u = t.unmatched();
        let running = vec![("s".to_string(), None)];
        let p = path.clone();
        let got = f.poll_watching(&running, |_| Some(p.clone()), &none, &u, &t.agents()).2;
        assert!(got.is_empty(), "toolu_1 finished before the prompt, 500 calls ago");
        writeln!(sub, "{}", call_line("toolu_2", "cargo test")).unwrap();
        sub.flush().unwrap();
        let got = f.poll_watching(&running, |_| Some(p.clone()), &none, &u, &t.agents()).2;
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].call, "toolu_2");
    }

    /// In a subagent's transcript already being followed: a line longer than a whole read is skipped (not stuck on),
    /// and a complete line that runs past the end of the read after it is read whole next time, not skipped too: here
    /// the result of the watched call, padded long.
    #[test]
    fn a_subagents_long_line_is_skipped_and_the_next_one_still_read() {
        use std::io::Write;
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("s.jsonl");
        std::fs::write(&path, "").unwrap();
        let dir = d.path().join("s").join("subagents");
        std::fs::create_dir_all(&dir).unwrap();
        let mut sub = std::fs::File::create(dir.join("agent-a1.jsonl")).unwrap();
        writeln!(sub, "{}", call_line("toolu_5", "touch sub.txt")).unwrap();
        sub.flush().unwrap();
        let mut f = Follower::default();
        let running = vec![("s".to_string(), None)];
        let find = |_: &str| Some(path.clone());
        let agents = std::collections::HashMap::from([("s".to_string(), "a1".to_string())]);
        let watch = std::collections::HashMap::from([("s".to_string(), "toolu_5".to_string())]);
        assert!(
            f.poll_watching(&running, find, &watch, &Unmatched::new(), &agents).1.is_empty(),
            "followed from its start"
        );
        let big = format!("{{\"type\":\"user\",\"content\":\"{}\"}}", "x".repeat(READ_MAX as usize + 100));
        writeln!(sub, "{big}").unwrap();
        let result = json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_5",
            // Long enough to run past the end of the read that finds its start, short enough for one read of its own.
            "content": "y".repeat(READ_MAX as usize - 200)}]}});
        writeln!(sub, "{result}").unwrap();
        sub.flush().unwrap();
        let mut got = vec![];
        for _ in 0..5 {
            got = f.poll_watching(&running, find, &watch, &Unmatched::new(), &agents).1;
            if !got.is_empty() {
                break;
            }
        }
        assert_eq!(got, [("s".to_string(), "toolu_5".to_string())]);
    }

    /// A prompt's tool call gets its result (a question answered, or dismissed with Esc): the follower says so once.
    #[test]
    fn the_result_of_a_watched_prompt_call_is_reported() {
        use std::io::Write;
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("s.jsonl");
        let mut file = std::fs::File::create(&path).unwrap();
        writeln!(
            file,
            "{}",
            json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": "toolu_1", "name": "AskUserQuestion"}]}})
        )
        .unwrap();
        file.flush().unwrap();
        let mut f = Follower::default();
        let running = vec![("s".to_string(), None)];
        let find = |_: &str| Some(path.clone());
        let watch = std::collections::HashMap::from([("s".to_string(), "toolu_1".to_string())]);
        assert!(
            f.poll_watching(&running, find, &watch, &Unmatched::new(), &std::collections::HashMap::new()).1.is_empty(),
            "no result yet"
        );
        writeln!(
            file,
            "{}",
            json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "toolu_1", "is_error": true,
             "content": "The user doesn't want to proceed with this tool use."}]}})
        )
        .unwrap();
        file.flush().unwrap();
        assert_eq!(
            f.poll_watching(&running, find, &watch, &Unmatched::new(), &std::collections::HashMap::new()).1,
            [("s".to_string(), "toolu_1".to_string())]
        );
        assert!(
            f.poll_watching(&running, find, &watch, &Unmatched::new(), &std::collections::HashMap::new()).1.is_empty(),
            "once"
        );
        // Text that merely mentions the call (an assistant quoting it) isn't its result.
        let f2 = &mut Follower::default();
        let path2 = d.path().join("t.jsonl");
        std::fs::write(
            &path2,
            format!(
                "{}\n",
                json!({"type": "assistant", "message": {"content": [{"type": "text",
            "text": "{\"type\":\"tool_result\",\"tool_use_id\":\"toolu_1\"}"}]}})
            ),
        )
        .unwrap();
        let find2 = |_: &str| Some(path2.clone());
        assert!(
            f2.poll_watching(&running, find2, &watch, &Unmatched::new(), &std::collections::HashMap::new())
                .1
                .is_empty()
        );
        // Another call's result isn't it.
        let other = std::collections::HashMap::from([("s".to_string(), "toolu_2".to_string())]);
        writeln!(
            file,
            "{}",
            json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "toolu_9", "content": "x"}]}})
        )
        .unwrap();
        file.flush().unwrap();
        assert!(
            f.poll_watching(&running, find, &other, &Unmatched::new(), &std::collections::HashMap::new()).1.is_empty()
        );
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
