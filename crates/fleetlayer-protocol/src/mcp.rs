//! Fleetlayer's own MCP tools (`docs/mcp.md`): the definitions every Fleetlayer MCP server offers, and what turns a
//! call's arguments into a node request where the CLI does the same.
//!
//! The definitions are `mcp-tools.json` beside this crate, generated from the CLI's own command definitions (clap) by
//! a test in `fleetlayer-cli` (`mcp_tools.rs`), which fails when they differ: run it with
//! `FLEETLAYER_UPDATE_MCP_TOOLS=1` to write the file again. The node serves them to its sessions
//! (`fleetlayer mcp serve`); a public server for cloud agents can serve the same file.

use serde_json::{Value, json};

/// The MCP server's name: Claude Code shows its tools as `mcp__fleetlayer__<tool>`.
pub const SERVER_NAME: &str = "fleetlayer";

/// The tool definitions, as `tools/list` answers them.
pub const TOOLS_JSON: &str = include_str!("../mcp-tools.json");

/// The tool definitions: `[{name, description, inputSchema}]`.
pub fn tools() -> Value {
    serde_json::from_str(TOOLS_JSON).expect("mcp-tools.json is JSON")
}

/// The tools an interviewer's session gets in place of every other (sc-9183), served only on a node with
/// `role: interviewer`: its answer to its guest and its note about it.
pub fn interviewer_tools() -> Value {
    json!([
        {"name": "reply",
         "description": "Answer the guest you're interviewing. It reaches only that guest's agents: the one that wrote \
                         last, or `to` (one that wrote in the last day, as its messages name it).",
         "inputSchema": {"type": "object", "properties": {
             "text": {"type": "string", "description": "Your answer, at most 8 KiB."},
             "to": {"type": "string", "description": "Which of the guest's agents, as its messages name it."}},
           "required": ["text"]}},
        {"name": "note",
         "description": "Write down what you've learned about the guest, for the people who run this fleet: who they \
                         are, what they want, whether it fits. Each note is kept as written; a new one supersedes the \
                         last. At most 50.",
         "inputSchema": {"type": "object", "properties": {
             "text": {"type": "string", "description": "The note, at most 4 KiB."}},
           "required": ["text"]}}
    ])
}

/// The MCP protocol versions the server answers in, newest first. A client asking for another gets the newest.
pub const PROTOCOL_VERSIONS: [&str; 3] = ["2025-11-25", "2025-06-18", "2025-03-26"];

/// What the server tells the agent at the start (`instructions`). Agents whose harness defers MCP tools see only this
/// and the tools' names until they look one up, so it says what each is for. At most 4,096 characters (Claude Code
/// drops the rest).
pub const INSTRUCTIONS: &str = "\
Fleetlayer connects this session to the other agent sessions on every machine of the fleet. These tools do what the \
`fleetlayer` CLI does, as this session, under the same access rules: prefer them to the CLI in a conversation (no \
shell quoting), and keep the CLI for scripts.

- msg_send: message another session (`<tab>@<node>`). Reply to a message the same way, to the sender it names. It \
fails at once if that session isn't running; nothing is queued.
- sessions, fleet: the sessions on this node, or every node and session in the fleet with what each is doing.
- me: what this session may use (sessions to message, shared tools, pages spaces, nodes to start sessions on).
- transcript: read part of another session's transcript.
- watch: be told once when something happens (another session stops working, a CI result, an alert).
- session_start, session_resume: start or resume a session in a new tab, here or on another node.
- lease_acquire, lease_release, lease_list: take a slot on a shared build server before heavy work, release it after.
- pages_reply: answer in a page's chat.

A refusal names the rule that refused it: don't retry the same call. A call that waits for the person's approval \
says so; the answer arrives as a message.";

/// `30m`, `2h`, `7d` in seconds; `what` names the argument in the error.
pub fn duration_secs(d: &str, what: &str) -> Result<u64, String> {
    let d = d.trim();
    let (n, unit) = d.split_at(d.len().saturating_sub(1));
    let n: u64 = n.parse().map_err(|_| format!("{what} is like 30m, 2h or 1d"))?;
    Ok(match unit {
        "m" => n * 60,
        "h" => n * 3600,
        "d" => n * 86400,
        _ => return Err(format!("{what} is like 30m, 2h or 1d")),
    })
}

/// A watch, as `fleetlayer watch` and the `watch` tool give it.
#[derive(Debug, Default, Clone)]
pub struct Watch {
    pub channel: Option<String>,
    pub subject: Option<String>,
    pub kinds: Vec<String>,
    pub session: Option<String>,
    pub status: Vec<String>,
    /// `30m`, `2h`, `7d`.
    pub duration: String,
    pub note: Option<String>,
}

/// What `node/watch` takes for `w`, with `caller` as the CLI sends it: a watch on a session (`--session`) becomes one
/// on `session.status`.
pub fn watch_request(w: &Watch, caller: Value) -> Result<Value, String> {
    const STATUSES: [&str; 6] = ["idle", "done", "blocked", "working", "unknown", "gone"];
    let (channel, subject, kinds) = match &w.session {
        Some(s) => {
            if !s.contains('@') {
                return Err("session is <tab>@<node>".into());
            }
            let statuses: Vec<String> = if w.status.is_empty() {
                ["idle", "done", "blocked", "gone"].map(String::from).to_vec()
            } else {
                w.status.iter().map(|s| s.trim().to_string()).collect()
            };
            if let Some(bad) = statuses.iter().find(|s| !STATUSES.contains(&s.as_str())) {
                return Err(format!("status {bad}: one of {}", STATUSES.join(", ")));
            }
            let kinds: Vec<String> = statuses.iter().map(|s| format!("session.{s}")).collect();
            ("session.status".to_string(), Some(s.clone()), kinds)
        }
        None => match w.channel.clone().filter(|c| !c.is_empty()) {
            Some(c) => (c, w.subject.clone(), w.kinds.clone()),
            None => return Err("give a channel to watch, or a session".into()),
        },
    };
    Ok(json!({"channel": channel, "subject": subject, "kinds": kinds, "note": w.note,
        "forSecs": duration_secs(&w.duration, "for")?, "caller": caller}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tools_are_named_and_described_within_claude_codes_limits() {
        let tools = tools();
        let list = tools.as_array().unwrap();
        assert!(!list.is_empty());
        for t in list {
            let name = t["name"].as_str().unwrap();
            assert!(format!("mcp__{SERVER_NAME}__{name}").len() <= 64, "{name}");
            assert!(name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'), "{name}");
            assert!(t["description"].as_str().is_some_and(|d| !d.is_empty() && d.len() <= 4096), "{name}");
            assert_eq!(t["inputSchema"]["type"], "object", "{name}");
            for k in t["inputSchema"]["properties"].as_object().unwrap().keys() {
                assert!(k.len() <= 64 && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'), "{name}.{k}");
            }
        }
        assert!(INSTRUCTIONS.len() <= 4096);
    }

    #[test]
    fn a_watch_on_a_session_is_a_watch_on_its_status() {
        let w = Watch { session: Some("ci@laptop".into()), duration: "2h".into(), ..Default::default() };
        let v = watch_request(&w, json!({})).unwrap();
        assert_eq!(v["channel"], "session.status");
        assert_eq!(v["subject"], "ci@laptop");
        assert_eq!(v["kinds"], json!(["session.idle", "session.done", "session.blocked", "session.gone"]));
        assert_eq!(v["forSecs"], 7200);
        assert!(
            watch_request(
                &Watch { session: Some("ci".into()), duration: "1d".into(), ..Default::default() },
                json!({})
            )
            .is_err()
        );
        assert!(watch_request(&Watch { duration: "1d".into(), ..Default::default() }, json!({})).is_err());
        assert!(duration_secs("5x", "for").is_err());
    }
}
