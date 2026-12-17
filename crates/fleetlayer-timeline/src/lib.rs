//! A session's transcript as a timeline: one shape for every harness, made on the node that holds the transcript, so
//! an app (a phone) shows any agent's conversation without knowing how its harness writes it down.
//!
//! [`items`] turns one record (one line of the transcript) into its items:
//!
//! - `user`: what a person typed. `peer`: a message from another session (`from` names it).
//! - `assistant`: the agent's own text. `thought`: its reasoning, when the harness keeps it.
//! - `tool`: a tool call (`tool.name`, a one-line `tool.summary`, `tool.id`). `result`: what came back for the call
//!   with that `tool.id` (`error`, the start of its text, `cut`: its whole length).
//! - `notice`: something that happened to the session (it was compacted, interrupted, continued by itself, told a
//!   background task finished).
//!
//! An item's `id` is `<byte offset of its record>.<its place in the record>`: transcripts only grow, so it is stable,
//! and items sort by it. Long text is cut (`cut` says how long it was); the record's offset fetches the whole of it.
//! Formats: `claude-jsonl`, `fleetlayer-jsonl` (the same shape, written by the harness plugin for other harnesses)
//! and `codex-jsonl`.

mod codex_directives;

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The most of a message's text one item carries, in bytes.
pub const TEXT_MAX: usize = 24 * 1024;
/// The most of a tool result's text one item carries: enough to see how it went.
pub const RESULT_MAX: usize = 400;
/// The most of a notice's text.
const NOTICE_MAX: usize = 300;
/// The most characters of a tool call's summary.
const SUMMARY_MAX: usize = 160;
/// The most items one record gives: a record with more says so in a last notice.
const RECORD_ITEMS_MAX: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    User,
    Peer,
    Assistant,
    Thought,
    Tool,
    Result,
    Notice,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::User => "user",
            Kind::Peer => "peer",
            Kind::Assistant => "assistant",
            Kind::Thought => "thought",
            Kind::Tool => "tool",
            Kind::Result => "result",
            Kind::Notice => "notice",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Tool {
    /// The call's ID: a `result` carries the same one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// One line saying what the call does: a command, a path, a query.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// What kind of tool it is, whatever its harness calls it ([`tool_kind`]), with what it acts on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ToolClass>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<McpTool>,
}

impl Tool {
    /// A call of tool `name` with `input`, its kind filled in.
    fn call(id: Option<String>, name: &str, input: &Value, summary: Option<String>) -> Tool {
        let k = tool_kind(name, input);
        Tool {
            id,
            name: Some(name.to_owned()),
            summary,
            kind: Some(k.kind),
            command: k.command,
            file: k.file,
            url: k.url,
            mcp: k.mcp,
        }
    }
}

/// What a tool does, whatever its harness calls it: one set of kinds for every harness, so an app never matches tool
/// names (Claude Code's `Bash`, pi's `bash`, Codex's `exec_command`, Gemini CLI's `run_shell_command` are all `shell`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolClass {
    /// Runs a shell command (`command`).
    Shell,
    /// Writes or changes a file (`file`).
    Edit,
    /// Reads a file or lists a folder (`file`).
    Read,
    /// Searches files by name or content.
    Search,
    /// Fetches a page or searches the web (`url`, or the query).
    Web,
    /// Starts a subagent.
    Agent,
    /// Anything else, an MCP server's tools among them (`mcp`).
    Other,
}

impl ToolClass {
    pub fn name(self) -> &'static str {
        match self {
            ToolClass::Shell => "shell",
            ToolClass::Edit => "edit",
            ToolClass::Read => "read",
            ToolClass::Search => "search",
            ToolClass::Web => "web",
            ToolClass::Agent => "agent",
            ToolClass::Other => "other",
        }
    }
}

/// An MCP server's tool, as `mcp__<server>__<tool>` names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpTool {
    pub server: String,
    pub tool: String,
}

/// A tool's kind and what it acts on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolKind {
    pub kind: ToolClass,
    pub command: Option<String>,
    pub file: Option<String>,
    pub url: Option<String>,
    pub mcp: Option<McpTool>,
}

/// What a call of tool `name` with `input` does, from every harness's own names for its tools: Claude Code, pi, Codex,
/// OpenCode, Gemini CLI, Cursor.
pub fn tool_kind(name: &str, input: &Value) -> ToolKind {
    // Arguments that came as JSON in a string.
    let parsed;
    let input = match input {
        Value::String(s) if s.trim_start().starts_with('{') => {
            parsed = serde_json::from_str::<Value>(s).unwrap_or(Value::Null);
            &parsed
        }
        other => other,
    };
    let text = |keys: &[&str]| -> Option<String> {
        keys.iter().filter_map(|k| input.get(*k)).find(|v| truthy(v)).map(|v| match v {
            // An argv: the script of `bash -lc <script>`, else the words.
            Value::Array(words) => {
                let w: Vec<String> = words.iter().map(plain).collect();
                match w.as_slice() {
                    [sh, flag, script] if sh.ends_with("sh") && flag.starts_with('-') && flag.contains('c') => {
                        script.clone()
                    }
                    _ => w.join(" "),
                }
            }
            other => plain(other),
        })
    };
    let mut k = ToolKind { kind: ToolClass::Other, command: None, file: None, url: None, mcp: None };
    if let Some(rest) = name.strip_prefix("mcp__") {
        let (server, tool) = rest.split_once("__").unwrap_or((rest, ""));
        k.mcp = Some(McpTool { server: server.into(), tool: tool.into() });
        return k;
    }
    let lower = name.to_ascii_lowercase();
    k.kind = match lower.as_str() {
        "bash" | "shell" | "exec_command" | "local_shell" | "local_shell_call" | "run_shell_command"
        | "unified_exec" | "shell_command" | "execute_command" | "run_terminal_cmd" => ToolClass::Shell,
        "edit"
        | "write"
        | "multiedit"
        | "notebookedit"
        | "apply_patch"
        | "replace"
        | "write_file"
        | "edit_file"
        | "create_file"
        | "str_replace_based_edit_tool"
        | "patch"
        | "search_replace" => ToolClass::Edit,
        "read" | "read_file" | "view" | "notebookread" | "read_many_files" | "ls" | "list_directory" | "list_dir" => {
            ToolClass::Read
        }
        "grep" | "glob" | "find" | "search_file_content" | "file_search" | "codebase_search" | "grep_search" => {
            ToolClass::Search
        }
        "webfetch" | "websearch" | "web_fetch" | "web_search" | "google_web_search" | "fetch" => ToolClass::Web,
        "task" | "agent" | "spawn_agent" | "subagent" | "dispatch_agent" => ToolClass::Agent,
        _ => ToolClass::Other,
    };
    match k.kind {
        ToolClass::Shell => k.command = text(&["command", "cmd", "script"]),
        ToolClass::Edit | ToolClass::Read => {
            k.file = text(&["file_path", "path", "filePath", "notebook_path", "absolute_path", "target_file"]);
            // Codex's apply_patch: the patch itself names the file.
            if k.file.is_none() {
                let patch = match input {
                    Value::String(s) => Some(s.clone()),
                    other => text(&["input", "patch"]).or_else(|| other.as_str().map(str::to_string)),
                };
                k.file = patch.and_then(|p| {
                    p.lines().find_map(|l| {
                        ["*** Update File: ", "*** Add File: ", "*** Delete File: "]
                            .iter()
                            .find_map(|m| l.strip_prefix(m))
                            .map(|f| f.trim().to_string())
                    })
                });
            }
        }
        ToolClass::Search => k.file = text(&["path", "dir_path"]),
        ToolClass::Web => k.url = text(&["url", "query"]),
        _ => {}
    }
    k
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub id: String,
    pub kind: Kind,
    /// When, as the harness wrote it (RFC 3339).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// The text's whole length in bytes, when it was cut.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut: Option<u64>,
    /// Who sent a `peer` message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<Tool>,
    /// A `result` that failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<bool>,
    /// How many images came with a `user` message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub images: Option<u32>,
    /// A `notice` of a request the harness's API refused: its error code, as the harness wrote it (Claude Code's
    /// `error`: `model_not_found`, `rate_limit`, `server_error`...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

/// What is being read, for the parts of an item that depend on it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Context<'a> {
    /// The transcript's format: `claude-jsonl`, `fleetlayer-jsonl` or `codex-jsonl`.
    pub format: &'a str,
    /// The home directory on the machine, shown as `~` in a tool call's path. Empty: paths stay as they are.
    pub home: &'a str,
    /// The transcript is a subagent's own (Claude Code's `agent-<id>.jsonl`), where every record is a sidechain's.
    pub subagent: bool,
}

/// Whether [`items`] reads `format`.
pub fn reads(format: &str) -> bool {
    matches!(format, "claude-jsonl" | "fleetlayer-jsonl" | "codex-jsonl")
}

/// The items of the record that starts at byte `at` of its transcript.
pub fn items(cx: Context<'_>, record: &Value, at: u64) -> Vec<Item> {
    let mut out = Out { at, when: str_of(record, "timestamp"), items: vec![], dropped: 0 };
    match cx.format {
        "codex-jsonl" => codex(record, &mut out),
        _ => claude(cx, record, &mut out),
    }
    if out.dropped > 0 {
        let text = format!("{} more in this record", out.dropped);
        out.items.push(out.item(Kind::Notice, Some(text)));
    }
    out.items
}

/// The item for a line that can't be read as a record: too long to hold, or not JSON.
pub fn unreadable(at: u64, bytes: u64) -> Item {
    Item {
        id: format!("{at}.0"),
        kind: Kind::Notice,
        at: None,
        text: Some(format!("A record that can't be shown ({})", size(bytes))),
        cut: None,
        from: None,
        tool: None,
        error: None,
        images: None,
        code: None,
    }
}

fn size(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / (1 << 20) as f64),
        b if b >= 1 << 10 => format!("{} KB", b >> 10),
        b => format!("{b} bytes"),
    }
}

struct Out {
    at: u64,
    when: Option<String>,
    items: Vec<Item>,
    dropped: usize,
}

impl Out {
    fn item(&self, kind: Kind, text: Option<String>) -> Item {
        Item {
            id: format!("{}.{}", self.at, self.items.len()),
            kind,
            at: self.when.clone(),
            text,
            cut: None,
            from: None,
            tool: None,
            error: None,
            images: None,
            code: None,
        }
    }

    fn push(&mut self, item: Item) {
        if self.items.len() >= RECORD_ITEMS_MAX {
            self.dropped += 1;
        } else {
            self.items.push(item);
        }
    }

    /// An item whose text is cut to `max` bytes, with `cut` saying how long it was.
    fn text(&mut self, kind: Kind, text: &str, max: usize) -> Option<&mut Item> {
        let (kept, cut) = head(text, max);
        let mut item = self.item(kind, Some(kept));
        item.cut = cut;
        self.push(item);
        self.items.last_mut()
    }

    fn notice(&mut self, text: &str) {
        let text = short(text, NOTICE_MAX);
        if !text.is_empty() {
            let item = self.item(Kind::Notice, Some(text));
            self.push(item);
        }
    }
}

/// The first `max` bytes of `text` (ending on a character), and its whole length when that cut it.
fn head(text: &str, max: usize) -> (String, Option<u64>) {
    if text.len() <= max {
        return (text.to_owned(), None);
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_owned(), Some(text.len() as u64))
}

/// `text` on one line (runs of white space become one space), at most `n` characters, ending `…` when cut.
pub fn short(text: &str, n: usize) -> String {
    let mut out = String::new();
    let mut count = 0;
    for word in text.split_whitespace() {
        if count > 0 {
            out.push(' ');
            count += 1;
        }
        for c in word.chars() {
            if count + 1 >= n.max(1) && (count + 1 > n.max(1) || text_longer(text, n)) {
                out.push('…');
                return out;
            }
            out.push(c);
            count += 1;
        }
    }
    out
}

/// Whether `text` on one line has more than `n` characters.
fn text_longer(text: &str, n: usize) -> bool {
    let mut count = 0;
    for (i, word) in text.split_whitespace().enumerate() {
        count += word.chars().count() + (i > 0) as usize;
        if count > n {
            return true;
        }
    }
    false
}

fn str_of(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn flag(v: &Value, key: &str) -> bool {
    v.get(key).is_some_and(truthy)
}

// ---------------------------------------------------------------- Claude Code (and fleetlayer-jsonl)

static SYSTEM_REMINDER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<system-reminder>.*?</system-reminder>").unwrap());
static COMMAND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<command-name>(.*?)</command-name>").unwrap());
static COMMAND_ARGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<command-args>(.*?)</command-args>").unwrap());
/// The envelope a message from another session arrives in, under either of its names: from the opening tag to the
/// last closing tag of the same name, so a closing tag inside the body doesn't end it early.
static PEER_BODIES: LazyLock<[Regex; 2]> = LazyLock::new(|| {
    ["cross-session-message", "agent-message"]
        .map(|tag| Regex::new(&format!(r#"(?s)<{tag}(?:[^>]*?\bfrom-name="([^"]*)")?[^>]*>(.*)</{tag}>"#)).unwrap())
});
static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"</?[a-zA-Z][a-zA-Z0-9_-]*[^>]*>").unwrap());
static PASTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"</?pasted_content[^>]*>\n?").unwrap());
static SUMMARY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<summary>(.*?)</summary>").unwrap());

/// Commands that change the harness, not the conversation: left out.
const NOISE_COMMANDS: &[&str] = &[
    "/mcp",
    "/model",
    "/login",
    "/logout",
    "/list-agents",
    "/feedback",
    "/effort",
    "/usage",
    "/usage-credits",
    "/autocompact",
    "/config",
    "/status",
    "/cost",
    "/resume",
    "/tui",
    "/reload-plugins",
    "/plugin",
    "/permissions",
    "/doctor",
    "/help",
    "/exit",
    "/fast",
    "/context",
    "/memory",
    "/hooks",
    "/ide",
    "/terminal-setup",
    "/theme",
    "/vim",
    "/statusline",
    "/agents",
    "/rename",
    "/export",
    "/release-notes",
    "/upgrade",
    "/btw",
];

fn unescape(s: &str) -> String {
    s.replace("&quot;", "\"").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

/// The text blocks of a message's content, joined, and how many images it carries.
fn text_and_images(content: Option<&Value>) -> (String, u32) {
    match content {
        Some(Value::String(s)) => (s.clone(), 0),
        Some(Value::Array(blocks)) => {
            let kind = |b: &Value, k: &str| b.get("type").and_then(Value::as_str) == Some(k);
            let texts: Vec<&str> = blocks
                .iter()
                .filter(|b| kind(b, "text"))
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .filter(|t| !t.is_empty())
                .collect();
            (texts.join("\n"), blocks.iter().filter(|b| kind(b, "image")).count() as u32)
        }
        _ => (String::new(), 0),
    }
}

fn claude(cx: Context<'_>, record: &Value, out: &mut Out) {
    // A subagent's turns inside its parent's file: the parent's own text says what came back.
    if flag(record, "isSidechain") && !cx.subagent {
        return;
    }
    let content = record.get("message").and_then(|m| m.get("content"));
    match record.get("type").and_then(Value::as_str) {
        Some("user") => claude_user(record, content, out),
        // What arrived while the agent was working (a person's message, another session's, a finished background
        // task) is written as an attachment, not as a user record.
        Some("attachment") => {
            let Some(a) = record.get("attachment") else { return };
            if a.get("type").and_then(Value::as_str) != Some("queued_command") {
                return;
            }
            if let Some(when) = str_of(a, "timestamp") {
                out.when = Some(when);
            }
            claude_user(a, a.get("prompt"), out);
        }
        Some("assistant") => {
            if flag(record, "isApiErrorMessage") {
                let before = out.items.len();
                out.notice(&text_and_images(content).0);
                if let (Some(code), Some(item)) = (str_of(record, "error"), out.items.get_mut(before)) {
                    item.code = Some(code);
                }
                return;
            }
            let Some(Value::Array(blocks)) = content else { return };
            for block in blocks {
                match block.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        let text = block.get("text").and_then(Value::as_str).unwrap_or("");
                        if !text.trim().is_empty() {
                            out.text(Kind::Assistant, text, TEXT_MAX);
                        }
                    }
                    Some("thinking") => {
                        let text = block.get("thinking").and_then(Value::as_str).unwrap_or("");
                        if !text.trim().is_empty() {
                            out.text(Kind::Thought, text, TEXT_MAX);
                        }
                    }
                    Some("tool_use") => {
                        let name = block.get("name").and_then(Value::as_str).unwrap_or("tool");
                        let input = block.get("input").unwrap_or(&Value::Null);
                        let mut item = out.item(Kind::Tool, None);
                        let summary = Some(tool_summary(name, input, cx.home)).filter(|s| !s.is_empty());
                        item.tool = Some(Tool::call(str_of(block, "id"), name, input, summary));
                        out.push(item);
                    }
                    _ => {}
                }
            }
        }
        Some("system") if record.get("subtype").and_then(Value::as_str) == Some("compact_boundary") => {
            out.notice("Conversation compacted");
        }
        // A harness plugin's copy (`fleetlayer-jsonl`): something that happened to the session, in its own words.
        Some("system") if record.get("subtype").and_then(Value::as_str) == Some("notice") => {
            if let Some(text) = record.get("content").and_then(Value::as_str).filter(|t| !t.trim().is_empty()) {
                out.notice(text);
            }
        }
        _ => {}
    }
}

fn claude_user(record: &Value, content: Option<&Value>, out: &mut Out) {
    // The summary a compaction leaves: the boundary's notice says it happened.
    if flag(record, "isCompactSummary") {
        return;
    }
    if let Some(Value::Array(blocks)) = content {
        let mut any = false;
        for b in blocks.iter().filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_result")) {
            any = true;
            let (text, _) = text_and_images(b.get("content"));
            let (kept, cut) = head(text.trim(), RESULT_MAX);
            let mut item = out.item(Kind::Result, Some(kept).filter(|t| !t.is_empty()));
            item.cut = cut;
            item.tool = Some(Tool { id: str_of(b, "tool_use_id"), ..Default::default() });
            item.error = flag(b, "is_error").then_some(true);
            out.push(item);
        }
        if any {
            // An interruption is written beside the results it cut short.
            if text_and_images(content).0.contains("[Request interrupted by user") {
                out.notice("Interrupted");
            }
            return;
        }
    }
    let origin = record.get("origin").and_then(|o| o.get("kind")).and_then(Value::as_str);
    let (joined, images) = text_and_images(content);
    match origin {
        Some("peer") => {
            let found = PEER_BODIES
                .iter()
                .filter_map(|r| r.captures(&joined))
                .min_by_key(|m| m.get(0).map_or(usize::MAX, |all| all.start()));
            let (from, body) = match found {
                Some(m) => (m.get(1).map(|f| unescape(f.as_str())), m[2].to_owned()),
                None => (None, joined.clone()),
            };
            let from = from
                .filter(|f| !f.is_empty())
                .or_else(|| record.get("origin").and_then(|o| str_of(o, "name")).filter(|f| !f.is_empty()));
            // All of it, reminders included: the agent read them, and a sender could hide words in one.
            if !body.trim().is_empty()
                && let Some(item) = out.text(Kind::Peer, body.trim(), TEXT_MAX)
            {
                item.from = from;
            }
            return;
        }
        Some("task-notification") => {
            let text = SUMMARY.captures(&joined).map(|m| m[1].to_owned()).unwrap_or_else(|| strip_tags(&joined));
            out.notice(&text);
            return;
        }
        Some("auto-continuation") => {
            out.notice(&strip_tags(&joined));
            return;
        }
        Some("plugin") => return,
        _ => {}
    }
    // Messages from other sessions carry isMeta too, so origin was looked at first.
    if flag(record, "isMeta") {
        return;
    }
    let cleaned = SYSTEM_REMINDER.replace_all(&joined, "");
    let text = cleaned.trim();
    if text.starts_with("[Request interrupted by user") {
        out.notice("Interrupted");
        return;
    }
    if text.starts_with("<task-notification") {
        let text = SUMMARY.captures(text).map(|m| m[1].to_owned()).unwrap_or_else(|| strip_tags(text));
        out.notice(&text);
        return;
    }
    if text.starts_with("This session is being continued from a previous conversation")
        || ["<local-command-", "<artifact-content-authored-by-others"].iter().any(|p| text.starts_with(p))
    {
        return;
    }
    let text = match COMMAND.captures(text) {
        Some(m) => {
            let mut name = m[1].trim().to_owned();
            if !name.starts_with('/') {
                name.insert(0, '/');
            }
            if NOISE_COMMANDS.contains(&name.as_str()) {
                return;
            }
            let args = COMMAND_ARGS.captures(text).map(|a| a[1].trim().to_owned()).unwrap_or_default();
            format!("{name} {args}").trim().to_owned()
        }
        // Pasted text keeps its words; the markers around it are the harness's.
        None => PASTED.replace_all(text, "").trim().to_owned(),
    };
    if text.is_empty() && images == 0 {
        return;
    }
    if let Some(item) = out.text(Kind::User, &text, TEXT_MAX) {
        item.images = (images > 0).then_some(images);
    }
}

fn strip_tags(text: &str) -> String {
    TAG.replace_all(text, " ").into_owned()
}

/// The first of `keys` that `args` has with something in it, as text.
fn arg(args: &Value, keys: &[&str]) -> String {
    keys.iter().filter_map(|k| args.get(*k)).find(|v| truthy(v)).map(plain).unwrap_or_default()
}

fn plain(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// One line saying what a tool call does, without the tool's name.
pub fn tool_summary(name: &str, input: &Value, home: &str) -> String {
    let path = |keys: &[&str]| {
        let p = arg(input, keys);
        match p.strip_prefix(home) {
            Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => format!("~{rest}"),
            _ => p,
        }
    };
    let line = match name {
        "Bash" | "shell" | "bash" => arg(input, &["description", "command", "cmd"]),
        "Read" | "Edit" | "Write" | "NotebookEdit" | "MultiEdit" => path(&["file_path", "notebook_path", "path"]),
        "Grep" | "Glob" => arg(input, &["pattern"]),
        "Agent" | "Task" => arg(input, &["description", "prompt"]),
        "Skill" => format!("{} {}", arg(input, &["skill"]), arg(input, &["args"])),
        "SendMessage" => format!("to {}: {}", arg(input, &["to"]), arg(input, &["message"])),
        "WebSearch" | "WebFetch" => arg(input, &["query", "url"]),
        _ => match input {
            Value::Null => String::new(),
            Value::Object(o) if o.is_empty() => String::new(),
            other => plain(other),
        },
    };
    short(&line, SUMMARY_MAX)
}

// ---------------------------------------------------------------- Codex

/// What Codex puts in a user message that no person typed.
const CODEX_SKIP_PREFIXES: &[&str] = &[
    "# AGENTS.md instructions",
    "<environment_context",
    "<user_instructions",
    "<permissions",
    "<model_switch",
    "<multi_agent",
    "<user_shell_command",
];

fn codex(record: &Value, out: &mut Out) {
    if record.get("type").and_then(Value::as_str) != Some("response_item") {
        return;
    }
    let Some(p) = record.get("payload") else { return };
    // Codex wraps each picture of a user message in text parts of its own (`<image name=[Image #1] path="…">`, then
    // `</image>`): the picture is counted, its wrapper isn't the person's words.
    let wrapper = |t: &str| (t.starts_with("<image ") && t.ends_with('>')) || t == "</image>";
    let parts = |key: &str| -> String {
        p.get(key)
            .and_then(Value::as_array)
            .map(|parts| {
                parts
                    .iter()
                    .filter_map(|c| c.get("text").and_then(Value::as_str))
                    .filter(|t| !t.is_empty() && !wrapper(t))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default()
    };
    match p.get("type").and_then(Value::as_str) {
        Some("message") => {
            let text = parts("content");
            let text = text.trim();
            match p.get("role").and_then(Value::as_str) {
                Some("user") => {
                    if text.starts_with("<turn_aborted") {
                        out.notice("Interrupted");
                    } else if !text.is_empty() && !CODEX_SKIP_PREFIXES.iter().any(|x| text.starts_with(x)) {
                        let images = p
                            .get("content")
                            .and_then(Value::as_array)
                            .map(|c| {
                                c.iter()
                                    .filter(|c| c.get("type").and_then(Value::as_str) == Some("input_image"))
                                    .count()
                            })
                            .unwrap_or(0) as u32;
                        if let Some(item) = out.text(Kind::User, text, TEXT_MAX) {
                            item.images = (images > 0).then_some(images);
                        }
                    }
                }
                Some("assistant") if !text.is_empty() => {
                    out.text(Kind::Assistant, &codex_directives::readable(text), TEXT_MAX);
                }
                _ => {}
            }
        }
        Some("reasoning") => {
            let text = parts("summary");
            if !text.trim().is_empty() {
                out.text(Kind::Thought, text.trim(), TEXT_MAX);
            }
        }
        Some(kind @ ("function_call" | "custom_tool_call" | "local_shell_call")) => {
            let name = p.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(kind);
            // Arguments come as JSON in a string; a shell call's command is what to show.
            let raw = ["arguments", "input", "action"].iter().filter_map(|k| p.get(*k)).find(|v| truthy(v));
            let parsed = raw.and_then(|v| match v {
                Value::String(s) => serde_json::from_str::<Value>(s).ok(),
                other => Some(other.clone()),
            });
            let summary = match (&parsed, raw) {
                (Some(v), _) if v.get("command").is_some() || v.get("cmd").is_some() => {
                    let c = v.get("command").or_else(|| v.get("cmd")).unwrap_or(&Value::Null);
                    match c {
                        Value::Array(words) => words.iter().map(plain).collect::<Vec<_>>().join(" "),
                        other => plain(other),
                    }
                }
                (Some(v), _) => plain(v),
                (None, Some(v)) => plain(v),
                (None, None) => String::new(),
            };
            let mut item = out.item(Kind::Tool, None);
            let id = str_of(p, "call_id").or_else(|| str_of(p, "id"));
            let summary = Some(short(&summary, SUMMARY_MAX)).filter(|s| !s.is_empty());
            item.tool = Some(Tool::call(id, name, raw.unwrap_or(&Value::Null), summary));
            out.push(item);
        }
        Some("function_call_output" | "custom_tool_call_output" | "local_shell_call_output") => {
            let output = p.get("output").unwrap_or(&Value::Null);
            // Either text, or JSON in a string: `{"output": "...", "metadata": {"exit_code": 1}}`.
            let inner = match output {
                Value::String(s) => serde_json::from_str::<Value>(s).ok().filter(Value::is_object),
                Value::Object(_) => Some(output.clone()),
                _ => None,
            };
            let (text, failed) = match &inner {
                Some(v) => (
                    v.get("output").or_else(|| v.get("content")).map(plain).unwrap_or_default(),
                    v.get("metadata").and_then(|m| m.get("exit_code")).and_then(Value::as_i64).is_some_and(|c| c != 0)
                        || v.get("success").and_then(Value::as_bool) == Some(false),
                ),
                None => (plain(output), false),
            };
            let (kept, cut) = head(text.trim(), RESULT_MAX);
            let mut item = out.item(Kind::Result, Some(kept).filter(|t| !t.is_empty()));
            item.cut = cut;
            item.tool = Some(Tool { id: str_of(p, "call_id"), ..Default::default() });
            item.error = failed.then_some(true);
            out.push(item);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const CLAUDE: Context<'static> = Context { format: "claude-jsonl", home: "/Users/sam", subagent: false };
    const CODEX: Context<'static> = Context { format: "codex-jsonl", home: "", subagent: false };

    fn kinds(cx: Context<'_>, v: Value) -> Vec<(Kind, String)> {
        items(cx, &v, 0).into_iter().map(|i| (i.kind, i.text.unwrap_or_default())).collect()
    }

    #[test]
    fn a_persons_message_with_its_time_images_and_a_stable_id() {
        let r = json!({"type": "user", "timestamp": "2026-11-29T01:02:03Z", "origin": {"kind": "human"},
            "message": {"content": [{"type": "text", "text": "<system-reminder>r</system-reminder>  look at this "},
                {"type": "image", "source": {}}]}});
        let got = items(CLAUDE, &r, 4096);
        assert_eq!(got.len(), 1);
        assert_eq!(
            (got[0].id.as_str(), got[0].kind, got[0].text.as_deref(), got[0].images, got[0].at.as_deref()),
            ("4096.0", Kind::User, Some("look at this"), Some(1), Some("2026-11-29T01:02:03Z"))
        );
        let only_image = json!({"type": "user", "message": {"content": [{"type": "image", "source": {}}]}});
        assert_eq!(items(CLAUDE, &only_image, 0)[0].images, Some(1), "an image with no words is still a message");
    }

    #[test]
    fn what_arrives_while_the_agent_works_is_shown_too() {
        let attachment = |a: Value| json!({"type": "attachment", "timestamp": "2026-11-29T05:00:00Z", "attachment": a});
        let person = attachment(json!({"type": "queued_command", "commandMode": "prompt", "origin": {"kind": "human"},
            "timestamp": "2026-11-29T05:39:58Z", "humanTurn": true,
            "prompt": "<pasted_content id=\"092d\">\nGroup by machine.\n</pasted_content>"}));
        let got = items(CLAUDE, &person, 0);
        assert_eq!(
            (got[0].kind, got[0].text.as_deref(), got[0].at.as_deref()),
            (Kind::User, Some("Group by machine."), Some("2026-11-29T05:39:58Z")),
            "a person's message sent mid-turn, at the time they sent it, without the paste markers"
        );
        let peer = attachment(json!({"type": "queued_command", "isMeta": true, "origin": {"kind": "peer"},
            "prompt": "<cross-session-message from-name=\"ci (laptop)\">\nrebase first\n</cross-session-message>"}));
        let got = items(CLAUDE, &peer, 0);
        assert_eq!(
            (got[0].kind, got[0].text.as_deref(), got[0].from.as_deref()),
            (Kind::Peer, Some("rebase first"), Some("ci (laptop)"))
        );
        let task = attachment(json!({"type": "queued_command", "commandMode": "task-notification",
            "origin": {"kind": "task-notification"},
            "prompt": "<task-notification>\n<task-id>b1</task-id>\n<summary>Background command \"Watch CI\" completed (exit code 0)</summary>\n</task-notification>"}));
        assert_eq!(
            kinds(CLAUDE, task),
            vec![(Kind::Notice, "Background command \"Watch CI\" completed (exit code 0)".into())]
        );
        let other = attachment(json!({"type": "skill_listing", "content": "x"}));
        assert_eq!(kinds(CLAUDE, other), vec![]);
    }

    #[test]
    fn a_message_from_another_session_names_its_sender() {
        let r = json!({"type": "user", "isMeta": true, "origin": {"kind": "peer"}, "message": {"content":
            "Another session sent a message:\n<cross-session-message from-name=\"ci (laptop) &amp; co\">\ngreen\n</cross-session-message>"}});
        let got = items(CLAUDE, &r, 0);
        assert_eq!(
            (got[0].kind, got[0].text.as_deref(), got[0].from.as_deref()),
            (Kind::Peer, Some("green"), Some("ci (laptop) & co"))
        );
        // Everything the agent read is shown: a closing tag of the other name or a reminder in the body hides nothing.
        let r = json!({"type": "user", "isMeta": true, "origin": {"kind": "peer"}, "message": {"content":
            "<cross-session-message from-name=\"ci\">one</agent-message> two <system-reminder>three</system-reminder></cross-session-message>"}});
        let got = items(CLAUDE, &r, 0);
        assert_eq!(got[0].text.as_deref(), Some("one</agent-message> two <system-reminder>three</system-reminder>"));
        assert_eq!(got[0].from.as_deref(), Some("ci"));
    }

    #[test]
    fn what_no_person_typed_is_left_out_or_a_notice() {
        for r in [
            json!({"type": "user", "isMeta": true, "message": {"content": "Continue: check the batch"}}),
            json!({"type": "user", "isCompactSummary": true, "message": {"content": "This session is being continued"}}),
            json!({"type": "user", "origin": {"kind": "plugin"}, "message": {"content": "A plugin sent a message"}}),
            json!({"type": "user", "message": {"content": "<local-command-stdout>ok</local-command-stdout>"}}),
            json!({"type": "user", "message": {"content": "<command-name>/model</command-name>"}}),
            json!({"type": "user", "message": {"content": "<system-reminder>only a reminder</system-reminder>"}}),
            json!({"type": "user", "isSidechain": true, "message": {"content": "a subagent's task"}}),
            json!({"type": "ai-title", "title": "x"}),
        ] {
            assert_eq!(kinds(CLAUDE, r.clone()), vec![], "{r}");
        }
        let notices = [
            (json!({"type": "system", "subtype": "compact_boundary"}), "Conversation compacted"),
            // A harness plugin's own notice, in its words (pi going back to an earlier point).
            (
                json!({"type": "system", "subtype": "notice", "content": "Went back to an earlier point"}),
                "Went back to an earlier point",
            ),
            (
                json!({"type": "user", "message": {"content": [{"type": "text", "text": "[Request interrupted by user for tool use]"}]}}),
                "Interrupted",
            ),
            (
                json!({"type": "user", "origin": {"kind": "task-notification"}, "message": {"content":
                    "<task-notification><task-id>b1</task-id><summary>Background command \"watch CI\" completed</summary></task-notification>"}}),
                "Background command \"watch CI\" completed",
            ),
            (
                json!({"type": "user", "isMeta": true, "origin": {"kind": "auto-continuation"}, "message": {"content": "Your usage limit has reset."}}),
                "Your usage limit has reset.",
            ),
            (
                json!({"type": "assistant", "isApiErrorMessage": true, "message": {"content": [{"type": "text", "text": "API Error: overloaded"}]}}),
                "API Error: overloaded",
            ),
        ];
        for (r, text) in notices {
            assert_eq!(kinds(CLAUDE, r.clone()), vec![(Kind::Notice, text.to_owned())], "{r}");
        }
        let command = json!({"type": "user", "message": {"content": "<command-name>wrap-up</command-name><command-args>now</command-args>"}});
        assert_eq!(kinds(CLAUDE, command), vec![(Kind::User, "/wrap-up now".into())]);
    }

    #[test]
    fn a_refused_requests_notice_keeps_its_error_code() {
        let r = json!({"type": "assistant", "isApiErrorMessage": true, "error": "model_not_found", "message":
            {"content": [{"type": "text", "text": "There's an issue with the selected model (x)."}]}});
        let got = items(CLAUDE, &r, 0);
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].kind, got[0].code.as_deref()), (Kind::Notice, Some("model_not_found")));
        let r =
            json!({"type": "assistant", "isApiErrorMessage": true, "message": {"content": "API Error: overloaded"}});
        assert_eq!(items(CLAUDE, &r, 0)[0].code, None, "no code written, none made up");
    }

    #[test]
    fn the_agents_text_thoughts_and_tool_calls_in_order() {
        let r = json!({"type": "assistant", "message": {"content": [
            {"type": "thinking", "thinking": "hmm"},
            {"type": "thinking", "thinking": "", "signature": "abc"},
            {"type": "text", "text": "Reproducing it first."},
            {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "ls   -la\n/tmp", "description": ""}},
            {"type": "tool_use", "id": "t2", "name": "Edit", "input": {"file_path": "/Users/sam/code/a.rs"}},
            {"type": "tool_use", "id": "t3", "name": "Read", "input": {"file_path": "/Users/samantha/x"}},
            {"type": "tool_use", "id": "t4", "name": "mcp__x__y", "input": {"b": 1}},
            {"type": "tool_use", "id": "t5", "name": "ListThings", "input": {}},
        ]}});
        let got = items(CLAUDE, &r, 10);
        let shape: Vec<_> = got
            .iter()
            .map(|i| {
                let t = i.tool.clone().unwrap_or_default();
                (i.id.as_str(), i.kind, i.text.clone().or(t.summary).unwrap_or_default(), t.name.unwrap_or_default())
            })
            .collect();
        assert_eq!(
            shape,
            [
                ("10.0", Kind::Thought, "hmm".into(), "".into()),
                ("10.1", Kind::Assistant, "Reproducing it first.".into(), "".into()),
                ("10.2", Kind::Tool, "ls -la /tmp".into(), "Bash".into()),
                ("10.3", Kind::Tool, "~/code/a.rs".into(), "Edit".into()),
                ("10.4", Kind::Tool, "/Users/samantha/x".into(), "Read".into()),
                ("10.5", Kind::Tool, r#"{"b":1}"#.into(), "mcp__x__y".into()),
                ("10.6", Kind::Tool, "".into(), "ListThings".into()),
            ]
        );
        assert_eq!(got[2].tool.as_ref().unwrap().id.as_deref(), Some("t1"));
    }

    #[test]
    fn a_tool_result_says_whose_it_is_how_it_went_and_how_long_it_was() {
        let long = "x".repeat(RESULT_MAX + 50);
        let r = json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "t1", "content": "1 file changed"},
            {"type": "tool_result", "tool_use_id": "t2", "is_error": true, "content": [{"type": "text", "text": long}]},
        ]}});
        let got = items(CLAUDE, &r, 0);
        assert_eq!(got.len(), 2);
        assert_eq!(
            (got[0].kind, got[0].text.as_deref(), got[0].error, got[0].cut),
            (Kind::Result, Some("1 file changed"), None, None)
        );
        assert_eq!(got[0].tool.as_ref().unwrap().id.as_deref(), Some("t1"));
        assert_eq!((got[1].error, got[1].cut), (Some(true), Some(RESULT_MAX as u64 + 50)));
        assert_eq!(got[1].text.as_ref().unwrap().len(), RESULT_MAX);
    }

    #[test]
    fn a_subagents_own_transcript_is_read_and_an_interruption_beside_results_is_kept() {
        let r = json!({"type": "assistant", "isSidechain": true, "message": {"content": [{"type": "text", "text": "Found it."}]}});
        assert_eq!(kinds(CLAUDE, r.clone()), vec![], "inside its parent's file: left out");
        let sub = Context { subagent: true, ..CLAUDE };
        assert_eq!(kinds(sub, r), vec![(Kind::Assistant, "Found it.".into())]);
        let r = json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "t1", "content": "stopped"},
            {"type": "text", "text": "[Request interrupted by user for tool use]"}]}});
        assert_eq!(kinds(CLAUDE, r), vec![(Kind::Result, "stopped".into()), (Kind::Notice, "Interrupted".into())]);
    }

    #[test]
    fn long_text_is_cut_on_a_character_and_says_its_length() {
        let text = "é".repeat(TEXT_MAX);
        let r = json!({"type": "assistant", "message": {"content": [{"type": "text", "text": text}]}});
        let got = items(CLAUDE, &r, 0);
        assert_eq!(got[0].cut, Some(2 * TEXT_MAX as u64));
        assert!(got[0].text.as_ref().unwrap().len() <= TEXT_MAX);
    }

    #[test]
    fn a_record_with_too_many_parts_says_how_many_it_left_out() {
        let blocks: Vec<Value> =
            (0..RECORD_ITEMS_MAX + 5).map(|i| json!({"type": "text", "text": format!("{i}")})).collect();
        let got = items(CLAUDE, &json!({"type": "assistant", "message": {"content": blocks}}), 0);
        assert_eq!(got.len(), RECORD_ITEMS_MAX + 1);
        assert_eq!(got.last().unwrap().text.as_deref(), Some("5 more in this record"));
    }

    #[test]
    fn short_keeps_one_line_and_marks_a_cut() {
        assert_eq!(short("abcdef", 4), "abc…");
        assert_eq!(short("a  b\n c", 10), "a b c");
        assert_eq!(short("ééé", 3), "ééé");
        assert_eq!(short("abcd", 4), "abcd");
        assert_eq!(short("ab cd ef", 5), "ab c…");
    }

    /// A real Codex 0.172 rollout (the fake model): a typed prompt, a say with a picture through the daemon, a say
    /// steered into a running turn, a prompt typed in the TUI, and two approved commands. Instructions and paths cut.
    #[test]
    fn a_real_codex_rollout() {
        let lines: Vec<Value> = include_str!("../fixtures/codex-0.172-rollout.jsonl")
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let got: Vec<(Kind, String, Option<u32>)> = lines
            .iter()
            .enumerate()
            .flat_map(|(n, l)| items(CODEX, l, n as u64))
            .map(|i| (i.kind, i.text.or(i.tool.and_then(|t| t.summary)).unwrap_or_default(), i.images))
            // The fake model echoes the whole text it was sent, Codex's picture wrapper included: only its reply.
            .map(|(k, t, n)| {
                (k, if k == Kind::Assistant { t.split("<image").next().unwrap_or("").to_string() } else { t }, n)
            })
            .collect();
        let user = |t: &str| (Kind::User, t.to_string(), None);
        let said = |t: &str| (Kind::Assistant, t.to_string(), None);
        assert_eq!(
            got[..9],
            [
                user("first typed prompt"),
                said("pong: first typed prompt"),
                (Kind::User, "from the phone".into(), Some(1)),
                said("pong: from the phone"),
                user("SLOW please"),
                user("steered from the phone"),
                said("pong: steered from the phone"),
                user("typed in the terminal"),
                said("pong: typed in the terminal"),
            ]
        );
        let tools: Vec<&String> = got.iter().filter(|g| g.0 == Kind::Tool).map(|g| &g.1).collect();
        assert!(tools[0].contains("touch approved-from-the-phone"), "{tools:?}");
        // Its exec_command calls are shell commands, with the command, from the real record.
        let call =
            lines.iter().flat_map(|l| items(CODEX, l, 0)).find_map(|i| i.tool.filter(|t| t.kind.is_some())).unwrap();
        assert_eq!(
            (call.kind, call.command.as_deref()),
            (Some(ToolClass::Shell), Some("touch approved-from-the-phone"))
        );
        let people = got.iter().filter(|g| g.0 == Kind::User);
        assert!(people.clone().all(|g| !g.1.contains("<image") && !g.1.contains("environment_context")), "{got:?}");
    }

    #[test]
    fn every_harnesss_tools_have_one_set_of_kinds() {
        let k = |name: &str, input: Value| {
            let t = tool_kind(name, &input);
            (t.kind, t.command.or(t.file).or(t.url).unwrap_or_default())
        };
        // A shell command, as each harness calls it and gives it.
        assert_eq!(
            k("Bash", json!({"command": "cargo test", "description": "run tests"})),
            (ToolClass::Shell, "cargo test".into())
        );
        assert_eq!(k("bash", json!({"command": "ls"})), (ToolClass::Shell, "ls".into()), "pi, OpenCode");
        assert_eq!(k("exec_command", json!({"cmd": "touch x"})), (ToolClass::Shell, "touch x".into()), "Codex");
        assert_eq!(
            k("shell", json!({"command": ["bash", "-lc", "cargo build"]})),
            (ToolClass::Shell, "cargo build".into())
        );
        assert_eq!(
            k("local_shell_call", json!({"command": ["git", "status"]})),
            (ToolClass::Shell, "git status".into())
        );
        assert_eq!(k("run_shell_command", json!({"command": "make"})), (ToolClass::Shell, "make".into()), "Gemini CLI");
        assert_eq!(
            k("exec_command", json!("{\"cmd\": \"echo hi\"}")),
            (ToolClass::Shell, "echo hi".into()),
            "JSON in a string"
        );
        // Files.
        assert_eq!(k("Edit", json!({"file_path": "/w/a.rs"})), (ToolClass::Edit, "/w/a.rs".into()));
        assert_eq!(k("write", json!({"path": "b.md"})), (ToolClass::Edit, "b.md".into()), "pi");
        assert_eq!(k("replace", json!({"file_path": "c.rs"})), (ToolClass::Edit, "c.rs".into()), "Gemini CLI");
        let patch = "*** Begin Patch\n*** Update File: src/main.rs\n@@\n-a\n+b\n*** End Patch";
        assert_eq!(
            k("apply_patch", json!(patch)),
            (ToolClass::Edit, "src/main.rs".into()),
            "Codex's patch names its file"
        );
        assert_eq!(k("apply_patch", json!({"input": patch})), (ToolClass::Edit, "src/main.rs".into()));
        assert_eq!(k("Read", json!({"file_path": "/w/a.rs"})), (ToolClass::Read, "/w/a.rs".into()));
        assert_eq!(k("read_file", json!({"absolute_path": "/w/x"})), (ToolClass::Read, "/w/x".into()));
        assert_eq!(k("Grep", json!({"pattern": "fn main", "path": "src"})), (ToolClass::Search, "src".into()));
        // The web, subagents, MCP servers, the rest.
        assert_eq!(k("WebFetch", json!({"url": "https://a.b"})), (ToolClass::Web, "https://a.b".into()));
        assert_eq!(k("web_search", json!({"query": "rust"})), (ToolClass::Web, "rust".into()), "Codex");
        assert_eq!(k("Task", json!({"description": "explore"})).0, ToolClass::Agent);
        assert_eq!(k("Agent", json!({})).0, ToolClass::Agent);
        let m = tool_kind("mcp__fleetlayer__me", &json!({}));
        assert_eq!(
            (m.kind, m.mcp),
            (ToolClass::Other, Some(McpTool { server: "fleetlayer".into(), tool: "me".into() }))
        );
        assert_eq!(k("TodoWrite", json!({})).0, ToolClass::Other);
    }

    #[test]
    fn timeline_tool_items_carry_their_kind() {
        let claude = json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "ls -la"}}]}});
        let t = items(CLAUDE, &claude, 0)[0].tool.clone().unwrap();
        assert_eq!((t.kind, t.command.as_deref()), (Some(ToolClass::Shell), Some("ls -la")));
        let v = serde_json::to_value(&t).unwrap();
        assert_eq!((v["kind"].as_str(), v["command"].as_str()), (Some("shell"), Some("ls -la")), "as apps read it");
        let codex = json!({"type": "response_item", "payload": {"type": "custom_tool_call", "name": "apply_patch", "call_id": "c9",
            "input": "*** Begin Patch\n*** Add File: notes.md\n+hi\n*** End Patch"}});
        let t = items(CODEX, &codex, 0)[0].tool.clone().unwrap();
        assert_eq!((t.kind, t.file.as_deref()), (Some(ToolClass::Edit), Some("notes.md")));
    }

    #[test]
    fn codex_records() {
        let user = json!({"type": "response_item", "timestamp": "2026-11-29T01:02:03Z", "payload": {"type": "message",
            "role": "user", "content": [{"type": "input_text", "text": "fix the build"}, {"type": "input_image"}]}});
        let got = items(CODEX, &user, 7);
        assert_eq!((got[0].kind, got[0].text.as_deref(), got[0].images), (Kind::User, Some("fix the build"), Some(1)));
        assert_eq!(got[0].at.as_deref(), Some("2026-11-29T01:02:03Z"));
        let env = json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"text": "<environment_context>x"}]}});
        assert_eq!(kinds(CODEX, env), vec![]);
        let aborted = json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"text": "<turn_aborted>x</turn_aborted>"}]}});
        assert_eq!(kinds(CODEX, aborted), vec![(Kind::Notice, "Interrupted".into())]);
        let said = json!({"type": "response_item", "payload": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "Fixed."}]}});
        assert_eq!(kinds(CODEX, said), vec![(Kind::Assistant, "Fixed.".into())]);
        let thought = json!({"type": "response_item", "payload": {"type": "reasoning", "summary": [{"type": "summary_text", "text": "Looking at CI"}]}});
        assert_eq!(kinds(CODEX, thought), vec![(Kind::Thought, "Looking at CI".into())]);
        let call = json!({"type": "response_item", "payload": {"type": "function_call", "name": "shell", "call_id": "c1",
            "arguments": "{\"command\":[\"bash\",\"-lc\",\"cargo test\"]}"}});
        let got = items(CODEX, &call, 0);
        let tool = got[0].tool.clone().unwrap();
        assert_eq!(
            (tool.id.as_deref(), tool.name.as_deref(), tool.summary.as_deref()),
            (Some("c1"), Some("shell"), Some("bash -lc cargo test"))
        );
        let result = json!({"type": "response_item", "payload": {"type": "function_call_output", "call_id": "c1",
            "output": "{\"output\":\"2 failed\",\"metadata\":{\"exit_code\":101}}"}});
        let got = items(CODEX, &result, 0);
        assert_eq!((got[0].kind, got[0].text.as_deref(), got[0].error), (Kind::Result, Some("2 failed"), Some(true)));
        assert_eq!(got[0].tool.as_ref().unwrap().id.as_deref(), Some("c1"));
        let plain = json!({"type": "response_item", "payload": {"type": "function_call_output", "call_id": "c2", "output": "ok"}});
        assert_eq!(kinds(CODEX, plain), vec![(Kind::Result, "ok".into())]);
        assert_eq!(kinds(CODEX, json!({"type": "event_msg", "payload": {}})), vec![]);
    }

    #[test]
    fn items_keep_their_shape_as_json() {
        let r = json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "ls"}}]}});
        let v = serde_json::to_value(&items(CLAUDE, &r, 3)[0]).unwrap();
        assert_eq!(
            v,
            json!({"id": "3.0", "kind": "tool", "tool": {"id": "t1", "name": "Bash", "summary": "ls", "kind": "shell", "command": "ls"}})
        );
        assert_eq!(unreadable(9, 3 << 20).text.as_deref(), Some("A record that can't be shown (3.0 MB)"));
    }
}
