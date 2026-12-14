//! Transcripts in one shape. Each harness keeps its conversation its own way (pi and Gemini CLI as JSONL of their own,
//! OpenCode in SQLite behind `opencode export`, Cursor as JSONL); the node's readers, the phone's Conversation view and
//! `fleetlayer transcript --types user,assistant` read Claude Code's JSONL. So each plugin writes a copy in the part of
//! that shape they use, the format `fleetlayer-jsonl`:
//!
//! ```json
//! {"type":"user","timestamp":"…","sessionId":"…","message":{"role":"user","content":[{"type":"text","text":"…"}]}}
//! {"type":"assistant","timestamp":"…","sessionId":"…","message":{"role":"assistant","content":[
//!   {"type":"text","text":"…"},{"type":"tool_use","id":"…","name":"bash","input":{…}}]}}
//! {"type":"user","timestamp":"…","sessionId":"…","message":{"role":"user","content":[
//!   {"type":"tool_result","tool_use_id":"…","content":"…","is_error":false}]}}
//! ```

use std::io::{BufRead, Write};
use std::path::Path;

use serde_json::{Value, json};

pub const FORMAT: &str = "fleetlayer-jsonl";

/// The most of one tool result kept, in bytes: the copy is for reading the conversation, not replaying it.
const RESULT_MAX: usize = 16 * 1024;

pub(crate) fn line(kind: &str, session: &str, timestamp: Option<Value>, content: Vec<Value>) -> Value {
    let mut v = json!({"type": kind, "sessionId": session, "message": {"role": kind, "content": content}});
    if let Some(t) = timestamp.filter(|t| !t.is_null()) {
        v["timestamp"] = t;
    }
    v
}

pub(crate) fn text(t: &str) -> Value {
    json!({"type": "text", "text": t})
}

pub(crate) fn cut(s: String) -> String {
    if s.len() <= RESULT_MAX {
        return s;
    }
    let mut end = RESULT_MAX;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…[cut]", &s[..end])
}

/// The text in a content value: a string, or a list of `{type: "text", text}` (other items left out).
fn texts(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .filter_map(|i| match i {
                Value::String(s) => Some(s.as_str()),
                _ => i.get("text").and_then(Value::as_str),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn ms_to_iso(ms: &Value) -> Option<Value> {
    let ms = ms.as_i64()?;
    jiff::Timestamp::from_millisecond(ms).ok().map(|t| Value::String(t.to_string()))
}

/// A notice in the copy: something that happened to the session (it was compacted, it went back to an earlier point,
/// an extension said something), shown as such.
pub(crate) fn notice(session: &str, timestamp: Option<Value>, text: &str) -> Value {
    let mut v = json!({"type": "system", "subtype": "notice", "sessionId": session, "content": text});
    if let Some(t) = timestamp.filter(|t| !t.is_null()) {
        v["timestamp"] = t;
    }
    v
}

/// A user message's content as the copy has it: its text, then one image block per picture (counted by the
/// timeline; the picture itself stays in pi's own file).
fn user_content(content: &Value) -> Vec<Value> {
    let mut out = vec![];
    let t = texts(content);
    if !t.is_empty() {
        out.push(text(&t));
    }
    for i in content.as_array().into_iter().flatten().filter(|i| i["type"] == "image") {
        out.push(json!({"type": "image", "source": {"type": "file", "media_type": i["mimeType"]}}));
    }
    out
}

/// pi's session file, a tree: each entry names its parent (`parentId`), and going back to an earlier point (`/tree`, a
/// fork) leaves the branch it left in the same file. What the session is now is the path from its last entry back to
/// the root, as pi reads it on load, so only that path is copied, in order. A compaction on it shows where it happened
/// (everything before it stays, as in the terminal's scrollback); a point where the path continues from an earlier
/// entry, leaving another branch, says so.
pub fn from_pi_entries(records: &[Value], session: &str) -> Vec<Value> {
    use std::collections::HashMap;
    // An older session file (pi's version 1) is a plain list, its entries without IDs: read in order.
    if !records.iter().any(|r| r["type"] != "session" && r["id"].as_str().is_some()) {
        return records.iter().flat_map(|r| from_pi(r, session)).collect();
    }
    let entries: Vec<&Value> =
        records.iter().filter(|r| r["type"] != "session" && r["id"].as_str().is_some()).collect();
    let by_id: HashMap<&str, &Value> = entries.iter().filter_map(|e| Some((e["id"].as_str()?, *e))).collect();
    // How many children each entry has, and which came first: a later child is a branch taken after going back.
    let mut first_child: HashMap<&str, &str> = HashMap::new();
    for e in &entries {
        if let (Some(parent), Some(id)) = (e["parentId"].as_str(), e["id"].as_str()) {
            first_child.entry(parent).or_insert(id);
        }
    }
    let mut path = vec![];
    let mut seen = std::collections::HashSet::new();
    let mut at = entries.last().copied();
    while let Some(e) = at {
        if !seen.insert(e["id"].as_str()) {
            break; // a loop in a damaged file
        }
        path.push(e);
        at = e["parentId"].as_str().and_then(|p| by_id.get(p).copied());
    }
    path.reverse();
    let mut out = vec![];
    for e in path {
        let branched = e["parentId"]
            .as_str()
            .and_then(|p| first_child.get(p))
            .is_some_and(|first| Some(*first) != e["id"].as_str());
        if branched {
            out.push(notice(
                session,
                e.get("timestamp").cloned(),
                "Went back to an earlier point (the branch it left isn't shown)",
            ));
        }
        out.extend(from_pi(e, session));
    }
    out
}

/// One entry of pi's session file: a `message` (`{"role":"user|assistant|toolResult|bashExecution|custom|…"}`), a
/// `compaction`, a `branch_summary` or a `custom_message`; the rest (model and thinking-level changes, labels, an
/// extension's own state) isn't part of the conversation.
pub fn from_pi(record: &Value, session: &str) -> Vec<Value> {
    let ts = record.get("timestamp").cloned();
    match record["type"].as_str() {
        Some("compaction") => {
            return vec![json!({"type": "system", "subtype": "compact_boundary", "sessionId": session,
                "timestamp": ts.unwrap_or(Value::Null)})];
        }
        Some("branch_summary") => {
            return vec![notice(session, ts, "Went back to an earlier point, with a summary of the branch it left")];
        }
        // What an extension put into the conversation, when pi shows it.
        Some("custom_message") if record["display"] == true => {
            let t = texts(&record["content"]);
            return if t.is_empty() { vec![] } else { vec![notice(session, ts, &t)] };
        }
        Some("message") => {}
        _ => return vec![],
    }
    let m = &record["message"];
    match m["role"].as_str() {
        Some("user") => {
            let content = user_content(&m["content"]);
            if content.is_empty() { vec![] } else { vec![line("user", session, ts, content)] }
        }
        Some("assistant") => {
            let mut content = vec![];
            for item in m["content"].as_array().into_iter().flatten() {
                match item["type"].as_str() {
                    Some("text") => content.push(text(item["text"].as_str().unwrap_or(""))),
                    Some("thinking") => {
                        content.push(json!({"type": "thinking", "thinking": item["thinking"].as_str().unwrap_or("")}))
                    }
                    Some("toolCall") => content
                        .push(json!({"type": "tool_use", "id": item["id"], "name": item["name"],
                        "input": item["arguments"]})),
                    _ => {}
                }
            }
            if content.is_empty() { vec![] } else { vec![line("assistant", session, ts, content)] }
        }
        Some("toolResult") => vec![line(
            "user",
            session,
            ts,
            vec![json!({"type": "tool_result", "tool_use_id": m["toolCallId"], "content": cut(texts(&m["content"])),
                "is_error": m["isError"].as_bool().unwrap_or(false)})],
        )],
        // A command the person ran with `!`: theirs, with what it printed.
        Some("bashExecution") => {
            let command = m["command"].as_str().unwrap_or("");
            let output = cut(m["output"].as_str().unwrap_or("").trim_end().to_string());
            let t = if output.is_empty() { format!("! {command}") } else { format!("! {command}\n\n{output}") };
            vec![line("user", session, ts, vec![text(&t)])]
        }
        Some("custom") if m["display"] == true => {
            let t = texts(&m["content"]);
            if t.is_empty() { vec![] } else { vec![notice(session, ts, &t)] }
        }
        _ => vec![],
    }
}

/// pi's whole session file, its active path copied ([`from_pi_entries`]).
pub fn convert_pi(source: &Path, out: &Path, session: &str) -> Result<(), String> {
    let f = std::fs::File::open(source).map_err(|e| format!("reading {}: {e}", source.display()))?;
    let records: Vec<Value> = std::io::BufReader::new(f)
        .lines()
        .map_while(Result::ok)
        .filter_map(|l| serde_json::from_str(&l).ok())
        .collect();
    write_lines(out, &from_pi_entries(&records, session))
}

/// Gemini CLI's chat file: a metadata line, then `{"type":"user|gemini|info|…","content","toolCalls"?}` messages
/// and `{"$set":{…}}` patches.
pub fn from_gemini(record: &Value, session: &str) -> Vec<Value> {
    let ts = record.get("timestamp").cloned();
    match record["type"].as_str() {
        Some("user") => {
            let t = texts(&record["content"]);
            // The context Gemini CLI writes first isn't something anyone said.
            if t.is_empty() || t.starts_with("<session_context>") {
                vec![]
            } else {
                vec![line("user", session, ts, vec![text(&t)])]
            }
        }
        Some("gemini") => {
            let mut content = vec![];
            let t = texts(&record["content"]);
            if !t.is_empty() {
                content.push(text(&t));
            }
            let mut results = vec![];
            for call in record["toolCalls"].as_array().into_iter().flatten() {
                content
                    .push(json!({"type": "tool_use", "id": call["id"], "name": call["name"], "input": call["args"]}));
                if let Some(r) = call.get("result").filter(|r| !r.is_null()) {
                    let body = match r {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    };
                    results.push(json!({"type": "tool_result", "tool_use_id": call["id"], "content": cut(body),
                        "is_error": call["status"] == "error"}));
                }
            }
            let mut out = vec![];
            if !content.is_empty() {
                out.push(line("assistant", session, ts.clone(), content));
            }
            if !results.is_empty() {
                out.push(line("user", session, ts, results));
            }
            out
        }
        _ => vec![],
    }
}

/// Cursor's agent transcript: lines with a `role` and a `message.content` (the format isn't documented, so anything
/// else is passed over), or already in Claude's shape.
pub fn from_cursor(record: &Value, session: &str) -> Vec<Value> {
    let role =
        record["role"].as_str().or_else(|| record["type"].as_str()).or_else(|| record["message"]["role"].as_str());
    let kind = match role {
        Some("user") => "user",
        Some("assistant") => "assistant",
        _ => return vec![],
    };
    let raw = if record["message"].is_object() { &record["message"]["content"] } else { &record["content"] };
    let content: Vec<Value> = match raw {
        Value::String(s) if !s.is_empty() => vec![text(s)],
        Value::Array(items) => items
            .iter()
            .filter_map(|i| match i["type"].as_str() {
                Some("text") => Some(text(i["text"].as_str().unwrap_or(""))),
                Some("tool_use") | Some("tool_result") => Some(i.clone()),
                _ => None,
            })
            .collect(),
        _ => vec![],
    };
    if content.is_empty() {
        return vec![];
    }
    vec![line(kind, session, record.get("timestamp").cloned(), content)]
}

/// `opencode export <id>`: `{"info":{…},"messages":[{"info":{"role","time"},"parts":[…]}]}`.
pub fn from_opencode_export(export: &Value, session: &str) -> Vec<Value> {
    let mut out = vec![];
    for m in export["messages"].as_array().into_iter().flatten() {
        let ts = ms_to_iso(&m["info"]["time"]["created"]);
        let role = m["info"]["role"].as_str().unwrap_or("");
        let mut content = vec![];
        let mut results = vec![];
        for p in m["parts"].as_array().into_iter().flatten() {
            match p["type"].as_str() {
                Some("text") if p["synthetic"] != true => {
                    let t = p["text"].as_str().unwrap_or("");
                    if !t.is_empty() {
                        content.push(text(t));
                    }
                }
                Some("tool") => {
                    let state = &p["state"];
                    content.push(
                        json!({"type": "tool_use", "id": p["callID"], "name": p["tool"], "input": state["input"]}),
                    );
                    let body = state["output"].as_str().or_else(|| state["error"].as_str());
                    if let Some(body) = body {
                        results.push(json!({"type": "tool_result", "tool_use_id": p["callID"],
                            "content": cut(body.to_string()), "is_error": state["status"] == "error"}));
                    }
                }
                _ => {}
            }
        }
        let kind = if role == "user" { "user" } else { "assistant" };
        if !content.is_empty() {
            out.push(line(kind, session, ts.clone(), content));
        }
        if !results.is_empty() {
            out.push(line("user", session, ts, results));
        }
    }
    out
}

/// Convert a JSONL file line by line into `out`, replaced in one rename.
pub fn convert_jsonl(
    source: &Path,
    out: &Path,
    session: &str,
    each: fn(&Value, &str) -> Vec<Value>,
) -> Result<(), String> {
    let f = std::fs::File::open(source).map_err(|e| format!("reading {}: {e}", source.display()))?;
    let mut buf = Vec::new();
    for l in std::io::BufReader::new(f).lines().map_while(Result::ok) {
        let Ok(v) = serde_json::from_str::<Value>(&l) else { continue };
        for converted in each(&v, session) {
            serde_json::to_writer(&mut buf, &converted).map_err(|e| e.to_string())?;
            buf.write_all(b"\n").map_err(|e| e.to_string())?;
        }
    }
    crate::files::write_atomic(out, &buf)
}

pub fn write_lines(out: &Path, lines: &[Value]) -> Result<(), String> {
    let mut buf = Vec::new();
    for l in lines {
        serde_json::to_writer(&mut buf, l).map_err(|e| e.to_string())?;
        buf.push(b'\n');
    }
    crate::files::write_atomic(out, &buf)
}

/// Whether `out` needs writing again: missing, or older than `source`.
pub fn stale(source: &Path, out: &Path) -> bool {
    let m = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    match (m(source), m(out)) {
        (Some(s), Some(o)) => s > o,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn j(s: &str) -> Value {
        serde_json::from_str(s).unwrap()
    }

    #[test]
    fn pi_messages_tool_calls_and_results() {
        let user = j(
            r#"{"type":"message","timestamp":"t1","message":{"role":"user","content":[{"type":"text","text":"RUN: echo hi"}]}}"#,
        );
        let call = j(
            r#"{"type":"message","timestamp":"t2","message":{"role":"assistant","content":[{"type":"toolCall","id":"c1","name":"bash","arguments":{"command":"echo hi"}}]}}"#,
        );
        let result = j(
            r#"{"type":"message","timestamp":"t3","message":{"role":"toolResult","toolCallId":"c1","toolName":"bash","content":[{"type":"text","text":"hi\n"}],"isError":false}}"#,
        );
        let system = j(r#"{"type":"message","message":{"role":"system","content":"x"}}"#);
        assert_eq!(from_pi(&user, "s")[0]["message"]["content"][0]["text"], "RUN: echo hi");
        assert_eq!(from_pi(&user, "s")[0]["timestamp"], "t1");
        let c = &from_pi(&call, "s")[0];
        assert_eq!(
            (c["type"].as_str(), c["message"]["content"][0]["type"].as_str()),
            (Some("assistant"), Some("tool_use"))
        );
        assert_eq!(c["message"]["content"][0]["input"]["command"], "echo hi");
        let r = &from_pi(&result, "s")[0];
        assert_eq!((r["type"].as_str(), r["message"]["content"][0]["content"].as_str()), (Some("user"), Some("hi\n")));
        assert!(from_pi(&system, "s").is_empty());
        assert!(from_pi(&j(r#"{"type":"session","id":"x","cwd":"/a"}"#), "s").is_empty());
    }

    /// A real pi 1.7 session (the fake model): a picture, a `!` command, a tool call, two extension messages (one
    /// shown, one hidden), then back to the first reply and a different direction, three more turns, a compaction and
    /// one more turn. System prompt and paths cut.
    const PI_FIXTURE: &str = include_str!("../fixtures/pi-1.7-branched-compacted.jsonl");

    fn pi_records() -> Vec<Value> {
        PI_FIXTURE.lines().map(j).collect()
    }

    fn pi_record(id: &str) -> Value {
        pi_records().into_iter().find(|r| r["id"] == id).unwrap()
    }

    /// Each copied line in a few words: `user: …`, `assistant: …`, `notice: …`, `compacted`.
    fn gist(lines: &[Value]) -> Vec<String> {
        lines
            .iter()
            .map(|l| match (l["type"].as_str(), l["subtype"].as_str()) {
                (Some("system"), Some("compact_boundary")) => "compacted".into(),
                (Some("system"), _) => format!("notice: {}", l["content"].as_str().unwrap_or("")),
                (Some(kind), _) => {
                    let c = &l["message"]["content"][0];
                    format!("{kind}: {}", c["text"].as_str().or(c["name"].as_str()).unwrap_or(""))
                }
                _ => String::new(),
            })
            .collect()
    }

    #[test]
    fn a_pi_session_is_copied_along_the_path_it_is_on_now_with_its_compaction() {
        let copy = from_pi_entries(&pi_records(), "s");
        let words = |l: &str| l.split_whitespace().take(5).collect::<Vec<_>>().join(" ");
        let got: Vec<String> = gist(&copy).iter().map(|l| words(l)).collect();
        assert_eq!(
            got,
            [
                "user: first question",
                "assistant: pong: first question",
                "notice: Went back to an",
                "user: a different direction",
                "assistant: pong: a different direction",
                "user: the second step of",
                "assistant: pong: the second step",
                "user: the third step of",
                "assistant: pong: the third step",
                "compacted",
                "user: after the compaction",
                "assistant: pong: after the compaction",
            ]
        );
        // The branch it left (the picture, the shell, the tool call, the extension's notes) isn't in the copy.
        let all = serde_json::to_string(&copy).unwrap();
        for left in ["look at this", "echo from the shell", "tool ran", "A note from an extension"] {
            assert!(!all.contains(left), "{left}");
        }
    }

    #[test]
    fn pis_record_kinds_from_a_real_session() {
        // A say with a picture: the person's words, then the picture counted, never its bytes.
        let u = &from_pi(&pi_record("3434d5f1"), "s")[0]["message"]["content"];
        assert_eq!(u[0]["text"], "look at this");
        assert_eq!((u[1]["type"].as_str(), u[1]["source"]["media_type"].as_str()), (Some("image"), Some("image/png")));
        assert!(!serde_json::to_string(u).unwrap().contains("iVBOR"));
        // The person's `!` command, with what it printed.
        let b = &from_pi(&pi_record("d7a27c71"), "s")[0];
        assert_eq!(
            (b["type"].as_str(), b["message"]["content"][0]["text"].as_str()),
            (Some("user"), Some("! echo from the shell\n\nfrom the shell"))
        );
        // A tool call and its result.
        assert_eq!(from_pi(&pi_record("0ad47ef2"), "s")[0]["message"]["content"][0]["name"], "bash");
        assert_eq!(from_pi(&pi_record("65cfc758"), "s")[0]["message"]["content"][0]["content"], "tool ran\n");
        // An extension's message: shown when pi shows it.
        assert_eq!(gist(&from_pi(&pi_record("bc4b902c"), "s")), ["notice: A note from an extension"]);
        assert!(from_pi(&pi_record("d31212e9"), "s").is_empty(), "a hidden one");
        // Not the conversation: the system prompt, model and thinking-level changes.
        for id in ["44fd6f85", "ccfbf3d3", "7a489407"] {
            assert!(from_pi(&pi_record(id), "s").is_empty(), "{id}");
        }
        // Thinking (the fake model has none: pi's documented shape).
        let think = j(
            r#"{"type":"message","id":"t","message":{"role":"assistant","content":[{"type":"thinking","thinking":"hmm"},{"type":"text","text":"ok"}]}}"#,
        );
        assert_eq!(from_pi(&think, "s")[0]["message"]["content"][0], json!({"type": "thinking", "thinking": "hmm"}));
    }

    #[test]
    fn a_branch_with_a_summary_and_a_damaged_file() {
        let summary =
            j(r#"{"type":"branch_summary","id":"b","parentId":"a","timestamp":"t","fromId":"x","summary":"tried A"}"#);
        assert!(gist(&from_pi(&summary, "s"))[0].starts_with("notice: Went back"));
        // A parent that points at itself, or at nothing: copied as far as it goes.
        let looped = [j(r#"{"type":"message","id":"a","parentId":"a","message":{"role":"user","content":"hi"}}"#)];
        assert_eq!(gist(&from_pi_entries(&looped, "s")), ["user: hi"]);
        let orphan = [j(r#"{"type":"message","id":"a","parentId":"gone","message":{"role":"user","content":"hi"}}"#)];
        assert_eq!(gist(&from_pi_entries(&orphan, "s")), ["user: hi"]);
        // An older file, a plain list without IDs: in order.
        let linear = [
            j(r#"{"type":"message","message":{"role":"user","content":"one"}}"#),
            j(r#"{"type":"message","message":{"role":"user","content":"two"}}"#),
        ];
        assert_eq!(gist(&from_pi_entries(&linear, "s")), ["user: one", "user: two"]);
    }

    #[test]
    fn gemini_drops_its_own_context_and_patches() {
        let ctx = j(r#"{"type":"user","content":[{"text":"<session_context>\nThis is the Gemini CLI."}]}"#);
        let user = j(r#"{"type":"user","timestamp":"t","content":[{"text":"hello-gemini"}]}"#);
        let reply = j(
            r#"{"type":"gemini","content":"pong","toolCalls":[{"id":"t1","name":"run_shell_command","args":{"command":"ls"},"result":"a\nb","status":"success"}]}"#,
        );
        assert!(from_gemini(&ctx, "s").is_empty());
        assert!(from_gemini(&j(r#"{"$set":{"lastUpdated":"x"}}"#), "s").is_empty());
        assert!(from_gemini(&j(r#"{"sessionId":"s","projectHash":"h","kind":"main"}"#), "s").is_empty());
        assert_eq!(from_gemini(&user, "s")[0]["message"]["content"][0]["text"], "hello-gemini");
        let r = from_gemini(&reply, "s");
        assert_eq!(r.len(), 2, "the reply, then the tool's result");
        assert_eq!(r[0]["message"]["content"][1]["name"], "run_shell_command");
        assert_eq!(r[1]["message"]["content"][0]["content"], "a\nb");
    }

    #[test]
    fn opencode_exports_become_turns() {
        let e = j(r#"{"info":{"id":"ses_1"},"messages":[
          {"info":{"role":"user","time":{"created":1795856344819}},"parts":[{"type":"text","text":"first message"}]},
          {"info":{"role":"assistant","time":{"created":1795856344833}},"parts":[{"type":"step-start"},
            {"type":"tool","callID":"c1","tool":"bash","state":{"status":"completed","input":{"command":"ls"},"output":"a"}},
            {"type":"text","text":"done"}]}]}"#);
        let out = from_opencode_export(&e, "ses_1");
        assert_eq!(out.len(), 3);
        assert_eq!(out[0]["message"]["content"][0]["text"], "first message");
        assert!(out[0]["timestamp"].as_str().unwrap().starts_with("2026-11-28"));
        assert_eq!(out[1]["message"]["content"][0]["type"], "tool_use");
        assert_eq!(out[1]["message"]["content"][1]["text"], "done");
        assert_eq!(out[2]["message"]["content"][0]["tool_use_id"], "c1");
    }

    #[test]
    fn cursor_lines_with_a_role() {
        let u = j(r#"{"role":"user","message":{"content":[{"type":"text","text":"hi"}]}}"#);
        let a = j(r#"{"role":"assistant","message":{"content":"hello"}}"#);
        assert_eq!(from_cursor(&u, "c")[0]["message"]["content"][0]["text"], "hi");
        assert_eq!(from_cursor(&a, "c")[0]["message"]["content"][0]["text"], "hello");
        assert!(from_cursor(&j(r#"{"role":"system","message":{"content":"x"}}"#), "c").is_empty());
    }

    #[test]
    fn long_results_are_cut() {
        assert!(cut("é".repeat(RESULT_MAX)).ends_with("…[cut]"));
        assert_eq!(cut("short".into()), "short");
    }
}
