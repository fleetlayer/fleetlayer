//! `fleetlayer attach` for a session with no terminal (an agent an ACP plugin runs, sc-8984): a small chat view in
//! the terminal instead. Its conversation as it happens (from its transcript, read every two seconds), a line to type
//! messages into (sent as a message from you, as `fleetlayer msg send` sends one), its permission prompts shown as
//! they come with their options, and slash commands for the rest: `/pick <n>` answers the prompt, `/stop` stops its
//! turn, `/now` has it read what's queued, `/quit` leaves (so does Ctrl-D).

use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};

/// How much of the conversation shows when the view opens.
const FIRST_BYTES: u64 = 16 * 1024;
/// A tool's result shows as its first line, cut to this.
const RESULT_LINE: usize = 160;

/// Whether an attach refusal means the session has no terminal to stream, so a chat view is what fits.
pub fn no_terminal(why: &str) -> bool {
    why.contains("has no session manager") || why.contains("can't stream terminals")
}

fn cut(s: &str, max: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= max { s } else { format!("{}…", s.chars().take(max - 1).collect::<String>()) }
}

/// The lines one transcript record shows as (`fleetlayer-jsonl` and Claude Code's shape alike).
pub fn render(line: &Value) -> Vec<String> {
    let kind = line["type"].as_str().unwrap_or_default();
    if kind == "system" {
        return line["content"].as_str().map(|c| vec![format!("-- {c}")]).unwrap_or_default();
    }
    if kind != "user" && kind != "assistant" {
        return vec![];
    }
    let content = &line["message"]["content"];
    let blocks: Vec<Value> = match content {
        Value::String(s) => vec![json!({"type": "text", "text": s})],
        Value::Array(a) => a.clone(),
        _ => vec![],
    };
    let who = if kind == "user" { "you" } else { "agent" };
    blocks
        .iter()
        .filter_map(|b| match b["type"].as_str()? {
            "text" => {
                let t = b["text"].as_str()?.trim();
                (!t.is_empty()).then(|| format!("{who}: {t}"))
            }
            "tool_use" => {
                let input = &b["input"];
                let brief = ["command", "file_path", "path", "url", "pattern", "query"]
                    .iter()
                    .find_map(|k| input[*k].as_str())
                    .map(|s| format!(" {}", cut(s, 100)))
                    .unwrap_or_default();
                Some(format!("  → {}{brief}", b["name"].as_str().unwrap_or("a tool")))
            }
            "tool_result" => {
                let text = match &b["content"] {
                    Value::String(s) => s.clone(),
                    Value::Array(a) => a.iter().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join(" "),
                    _ => String::new(),
                };
                let first = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("(nothing)");
                let mark = if b["is_error"] == true { "✗" } else { "←" };
                Some(format!("  {mark} {}", cut(first, RESULT_LINE)))
            }
            _ => None,
        })
        .collect()
}

/// The prompt a session waits on, as lines: its question and numbered options.
pub fn prompt_lines(prompt: &Value) -> Vec<String> {
    let mut out = vec![];
    let questions = prompt["questions"].as_array().cloned().unwrap_or_else(|| vec![prompt.clone()]);
    for q in &questions {
        let text = q["question"].as_str().or(q["title"].as_str()).or(prompt["title"].as_str()).unwrap_or("It asks:");
        out.push(format!("?? {text}"));
        for (i, o) in q["options"].as_array().into_iter().flatten().enumerate() {
            let label = o["label"].as_str().or(o.as_str()).unwrap_or("?");
            out.push(format!("   {}. {label}", i + 1));
        }
    }
    out.push("   (/pick <n> to answer)".into());
    out
}

/// The session `target` names in the fleet (`<tab>@<node>`, a tab on this node, or a session ID).
fn find<'a>(fleet: &'a Value, target: &str, here: &str) -> Option<&'a Value> {
    let (tab, node) = target.rsplit_once('@').unwrap_or((target, here));
    fleet["sessions"].as_array()?.iter().find(|s| {
        s["ended"].is_null()
            && (s["sessionId"] == target
                || (s["meta"]["tab"] == tab && (node.is_empty() || s["node"].as_str().is_none_or(|n| n == node))))
    })
}

pub async fn run(socket: &Path, target: &str, observe: bool, why: Option<&str>) -> anyhow::Result<()> {
    let (peer, _task) = crate::secrets::node_peer(socket, "the chat view").await?;
    let caller = crate::caller();
    let me: Value = peer.request("node/me", &json!({"caller": caller})).await.unwrap_or_default();
    let here = me["node"].as_str().unwrap_or_default().to_string();
    println!(
        "{target} has no terminal: this is its conversation. {}",
        if observe {
            "Only watching. /quit or Ctrl-D leaves."
        } else {
            "Type a message and Enter to send it. /pick <n> answers its prompt, /stop stops its turn, /now has it read \
             what's queued, /quit or Ctrl-D leaves."
        }
    );
    let mut offset: Option<u64> = None;
    let mut shown_prompt: Option<String> = None;
    let mut prompt_id: Option<String> = None;
    let mut stdin = BufReader::new(tokio::io::stdin()).lines();
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    loop {
        tokio::select! {
            _ = tick.tick() => {
                let req = match offset {
                    None => json!({"to": target, "tail": FIRST_BYTES, "why": why, "caller": caller}),
                    Some(o) => json!({"to": target, "offset": o, "why": why, "caller": caller}),
                };
                match peer.request_within::<_, Value>("node/transcript_read", &req, Duration::from_secs(30)).await {
                    Ok(v) => {
                        use base64::Engine as _;
                        let data = v["data"].as_str().unwrap_or("");
                        let bytes = base64::engine::general_purpose::STANDARD.decode(data).unwrap_or_default();
                        let text = String::from_utf8_lossy(&bytes);
                        // The first read starts mid-file: its first line may be cut, so it's skipped.
                        let skip = usize::from(offset.is_none() && v["offset"].as_u64().unwrap_or(0) > 0);
                        for l in text.lines().skip(skip) {
                            if let Ok(j) = serde_json::from_str::<Value>(l) {
                                for out in render(&j) {
                                    println!("{out}");
                                }
                            }
                        }
                        offset = v["next"].as_u64().or(offset);
                    }
                    Err(e) if offset.is_none() => anyhow::bail!("reading {target}'s conversation: {}", e.message),
                    Err(_) => {}
                }
                if let Ok(fleet) = peer.request_within::<_, Value>("node/fleet", &json!({"summaries": false}), Duration::from_secs(20)).await {
                    match find(&fleet, target, &here) {
                        None => {
                            println!("-- {target} has ended.");
                            return Ok(());
                        }
                        Some(s) => {
                            let p = &s["meta"]["prompt"];
                            let id = p["id"].as_str().map(str::to_string);
                            if !p.is_null() && id != shown_prompt {
                                for l in prompt_lines(p) {
                                    println!("{l}");
                                }
                                shown_prompt = id.clone();
                            }
                            prompt_id = id;
                        }
                    }
                }
            }
            line = stdin.next_line() => {
                let Some(line) = line? else { return Ok(()) };
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                if line == "/quit" {
                    return Ok(());
                }
                if observe {
                    println!("-- only watching: nothing you type reaches it");
                    continue;
                }
                let (method, req) = if let Some(n) = line.strip_prefix("/pick ") {
                    let Some(p) = prompt_id.clone() else {
                        println!("-- it isn't waiting on a prompt");
                        continue;
                    };
                    match crate::parse_answer(n.trim()) {
                        Ok(a) => ("node/session_answer", json!({"to": target, "prompt": p, "answers": [a], "why": why, "caller": caller})),
                        Err(e) => {
                            println!("-- {e}");
                            continue;
                        }
                    }
                } else if line == "/stop" {
                    ("node/session_interrupt", json!({"to": target, "why": why, "caller": caller}))
                } else if line == "/now" {
                    ("node/session_send_now", json!({"to": target, "why": why, "caller": caller}))
                } else if line.starts_with('/') && !line.starts_with("//") {
                    println!("-- /pick <n>, /stop, /now or /quit (start with // to send a line that begins with /)");
                    continue;
                } else {
                    let text = line.strip_prefix('/').filter(|_| line.starts_with("//")).unwrap_or(line);
                    ("_fleetlayer.dev/message/send", json!({"to": target, "text": text, "caller": caller, "why": why, "queue": true}))
                };
                match peer.request_within::<_, Value>(method, &req, Duration::from_secs(60)).await {
                    Ok(_) => {}
                    Err(e) => println!("-- {}", e.message),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_show_as_lines() {
        let said =
            json!({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": "fix it"}]}});
        assert_eq!(render(&said), ["you: fix it"]);
        let tool = json!({"type": "assistant", "message": {"content": [
            {"type": "thinking", "thinking": "hmm"},
            {"type": "text", "text": "Running the tests."},
            {"type": "tool_use", "id": "t1", "name": "cargo test", "input": {"command": "cargo test --workspace"}}]}});
        assert_eq!(render(&tool), ["agent: Running the tests.", "  → cargo test cargo test --workspace"]);
        let result = json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "t1", "content": "\n3 failed\nmore", "is_error": true}]}});
        assert_eq!(render(&result), ["  ✗ 3 failed"]);
        assert_eq!(
            render(&json!({"type": "system", "subtype": "notice", "content": "The turn was stopped."})),
            ["-- The turn was stopped."]
        );
        assert!(render(&json!({"type": "summary"})).is_empty());
    }

    #[test]
    fn a_prompt_shows_its_question_and_numbered_options() {
        let p = json!({"id": "p1", "questions": [{"question": "Run rm -rf build?", "options": [{"label": "Allow"}, {"label": "Deny"}]}]});
        assert_eq!(prompt_lines(&p), ["?? Run rm -rf build?", "   1. Allow", "   2. Deny", "   (/pick <n> to answer)"]);
        assert!(no_terminal("review on laptop has no session manager"));
        assert!(!no_terminal("not allowed"));
    }

    #[test]
    fn the_target_is_found_by_tab_node_or_id() {
        let fleet = json!({"sessions": [
            {"node": "laptop", "sessionId": "s1", "meta": {"tab": "review"}, "ended": null},
            {"node": "box", "sessionId": "s2", "meta": {"tab": "review"}, "ended": null}]});
        assert_eq!(find(&fleet, "review@box", "laptop").unwrap()["sessionId"], "s2");
        assert_eq!(find(&fleet, "review", "laptop").unwrap()["sessionId"], "s1");
        assert_eq!(find(&fleet, "s2", "laptop").unwrap()["sessionId"], "s2");
        assert!(find(&fleet, "gone@box", "laptop").is_none());
    }
}
