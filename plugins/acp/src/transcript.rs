//! A session's conversation, written by the host as it happens in the format the node's readers take
//! (`fleetlayer-jsonl`, Claude Code's shape: see the harness plugin's `transcript.rs`), from what the agent streams in
//! `session/update`: the agent's words and reasoning arrive in chunks and are written as one block once something
//! else comes (a tool call, the turn's end); a tool call is written when it starts, its result when it completes or
//! fails. A record is one line, appended and never rewritten, so offsets stay stable for readers that follow it.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

pub const FORMAT: &str = "fleetlayer-jsonl";

/// The most of one tool result kept, in bytes: the copy is for reading the conversation, not replaying it.
const RESULT_MAX: usize = 16 * 1024;

pub struct Recorder {
    path: PathBuf,
    session: String,
    /// The agent's words or reasoning so far: `("text" | "thinking", text)`.
    pending: Option<(&'static str, String)>,
}

fn now() -> String {
    jiff::Timestamp::now().to_string()
}

fn cut(mut s: String) -> String {
    if s.len() > RESULT_MAX {
        let mut end = RESULT_MAX;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
        s.push('…');
    }
    s
}

/// The text of ACP content: a content block, a tool call's `content` list (`{type: content, content: block}`, diffs
/// and terminals), or a plain string.
pub fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(items) => items.iter().map(text_of).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n"),
        Value::Object(o) => match o.get("type").and_then(Value::as_str) {
            Some("text") => o.get("text").and_then(Value::as_str).unwrap_or_default().to_string(),
            Some("content") => o.get("content").map(text_of).unwrap_or_default(),
            Some("diff") => format!("Changed {}", o.get("path").and_then(Value::as_str).unwrap_or("a file")),
            Some("resource_link") => o.get("uri").and_then(Value::as_str).unwrap_or_default().to_string(),
            Some("resource") => o["resource"]["text"].as_str().unwrap_or_default().to_string(),
            Some("image") => "[an image]".into(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

impl Recorder {
    pub fn new(dir: &Path, session: &str) -> Recorder {
        Recorder { path: dir.join(format!("{session}.jsonl")), session: session.to_string(), pending: None }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn write(&self, mut line: Value) {
        line["sessionId"] = json!(self.session);
        line["timestamp"] = json!(now());
        let appended = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .and_then(|mut f| writeln!(f, "{line}"));
        if let Err(e) = appended {
            tracing::warn!(session = %self.session, "writing the transcript: {e}");
        }
    }

    fn message(&self, role: &str, content: Vec<Value>) {
        self.write(json!({"type": role, "message": {"role": role, "content": content}}));
    }

    /// Write out the agent's words or reasoning gathered so far.
    pub fn flush(&mut self) {
        if let Some((kind, text)) = self.pending.take().filter(|(_, t)| !t.trim().is_empty()) {
            let block = if kind == "thinking" {
                json!({"type": "thinking", "thinking": text})
            } else {
                json!({"type": "text", "text": text})
            };
            self.message("assistant", vec![block]);
        }
    }

    /// What was sent to the agent as the next turn: a person's words, or a message whose text names its sender.
    pub fn prompt(&mut self, text: &str) {
        self.flush();
        self.message("user", vec![json!({"type": "text", "text": text})]);
    }

    /// Something that happened to the session, in its own words (the turn stopped, the host restarted).
    pub fn notice(&mut self, text: &str) {
        self.flush();
        self.write(json!({"type": "system", "subtype": "notice", "content": text}));
    }

    /// One `session/update`.
    pub fn update(&mut self, u: &Value) {
        let kind = u["sessionUpdate"].as_str().unwrap_or_default();
        match kind {
            "agent_message_chunk" | "agent_thought_chunk" => {
                let k = if kind == "agent_thought_chunk" { "thinking" } else { "text" };
                let piece = text_of(&u["content"]);
                match &mut self.pending {
                    Some((pk, text)) if *pk == k => text.push_str(&piece),
                    _ => {
                        self.flush();
                        self.pending = Some((k, piece));
                    }
                }
            }
            "tool_call" => {
                self.flush();
                let id = u["toolCallId"].as_str().unwrap_or_default();
                let name = u["title"].as_str().or(u["kind"].as_str()).unwrap_or("tool");
                let input = u.get("rawInput").cloned().filter(|v| !v.is_null()).unwrap_or_else(|| json!({}));
                self.message("assistant", vec![json!({"type": "tool_use", "id": id, "name": name, "input": input})]);
                if matches!(u["status"].as_str(), Some("completed" | "failed")) {
                    self.result(u);
                }
            }
            "tool_call_update" if matches!(u["status"].as_str(), Some("completed" | "failed")) => {
                self.flush();
                self.result(u);
            }
            "plan" => {
                self.flush();
                let lines: Vec<String> = u["entries"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|e| {
                        let mark = match e["status"].as_str() {
                            Some("completed") => "[x]",
                            Some("in_progress") => "[>]",
                            _ => "[ ]",
                        };
                        format!("{mark} {}", e["content"].as_str().unwrap_or_default())
                    })
                    .collect();
                if !lines.is_empty() {
                    self.message(
                        "assistant",
                        vec![json!({"type": "text", "text": format!("Plan:\n{}", lines.join("\n"))})],
                    );
                }
            }
            _ => {}
        }
    }

    fn result(&self, u: &Value) {
        let id = u["toolCallId"].as_str().unwrap_or_default();
        let mut text = u.get("content").map(text_of).unwrap_or_default();
        if text.is_empty() {
            text = match u.get("rawOutput") {
                Some(Value::String(s)) => s.clone(),
                Some(v) if !v.is_null() => v.to_string(),
                _ => String::new(),
            };
        }
        let failed = u["status"].as_str() == Some("failed");
        self.message(
            "user",
            vec![json!({"type": "tool_result", "tool_use_id": id, "content": cut(text), "is_error": failed})],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(r: &Recorder) -> Vec<Value> {
        std::fs::read_to_string(r.path()).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    #[test]
    fn chunks_become_one_block_and_tool_calls_their_use_and_result() {
        let d = tempfile::tempdir().unwrap();
        let mut r = Recorder::new(d.path(), "s1");
        r.prompt("fix the tests");
        r.update(&json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "Look "}}));
        r.update(&json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "first."}}));
        r.update(&json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Running "}}));
        r.update(&json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "them."}}));
        r.update(&json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "cargo test", "kind": "execute",
                         "status": "pending", "rawInput": {"command": "cargo test"}}));
        r.update(&json!({"sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "in_progress"}));
        r.update(&json!({"sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "failed",
                         "content": [{"type": "content", "content": {"type": "text", "text": "3 failed"}}]}));
        r.notice("The turn was stopped.");
        let l = lines(&r);
        assert_eq!(l.len(), 6, "{l:?}");
        assert_eq!(l[0]["message"]["content"][0]["text"], "fix the tests");
        assert_eq!(l[1]["message"]["content"][0], json!({"type": "thinking", "thinking": "Look first."}));
        assert_eq!(l[2]["message"]["content"][0], json!({"type": "text", "text": "Running them."}));
        assert_eq!(l[3]["message"]["content"][0]["type"], "tool_use");
        assert_eq!(l[3]["message"]["content"][0]["input"]["command"], "cargo test");
        assert_eq!(
            l[4]["message"]["content"][0],
            json!({"type": "tool_result", "tool_use_id": "t1", "content": "3 failed", "is_error": true})
        );
        assert_eq!(
            (l[5]["subtype"].as_str(), l[5]["content"].as_str()),
            (Some("notice"), Some("The turn was stopped."))
        );
        assert!(l.iter().all(|x| x["sessionId"] == "s1" && x["timestamp"].is_string()));
    }

    #[test]
    fn the_node_s_reader_takes_the_copy() {
        let d = tempfile::tempdir().unwrap();
        let mut r = Recorder::new(d.path(), "s1");
        r.prompt("hello");
        r.update(&json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "hi"}}));
        r.flush();
        let cx = fleetlayer_timeline::Context { format: FORMAT, home: "", subagent: false };
        let kinds: Vec<&str> =
            lines(&r).iter().flat_map(|l| fleetlayer_timeline::items(cx, l, 0)).map(|i| i.kind.name()).collect();
        assert_eq!(kinds, ["user", "assistant"]);
    }
}
