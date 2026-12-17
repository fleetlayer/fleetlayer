//! What a Claude Code session is waiting for, from Claude Code's own hooks rather than its screen.
//!
//! The plugin installs a few hooks in `~/.claude/settings.json` (every other key and hook kept, the file replaced in
//! one rename, through a symbolic link to the file it names). Each runs the plugin's own binary by a path that doesn't
//! depend on the session's PATH ([`command`]), asynchronously, so it can never hold Claude up or change what it does: the hook passes its JSON to the plugin's socket and exits 0 with no output, and exits 0 too when the
//! plugin isn't running or isn't installed on that machine.
//!
//! From those events the [`Tracker`] keeps, per session, the prompt it's blocked on (an `AskUserQuestion` menu, a
//! permission prompt, a plan to approve) and the background work Claude Code reported still running when it last
//! stopped.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use fleetlayer_protocol::ext::{
    BackgroundTask, BlockedPrompt, PromptKind, PromptOption, PromptQuestion, PromptTool, Turn, TurnCause,
};
use jiff::Timestamp;
use serde_json::{Map, Value, json};

/// What marks a hook as this plugin's, so installing again replaces it and nothing else.
const MARK: &str = "fleetlayer-claude-code";

/// The hook's command: this plugin's own binary by a path that doesn't depend on the session's PATH (which can hold
/// relative entries such as `./node_modules/.bin`, so a cloned repo could put its own program first), quiet and
/// successful whatever happens. Under the home folder it's written from `$HOME`, which the shell expands when the hook
/// runs, so a settings file shared between machines works on each; elsewhere it's the absolute path.
pub fn command(exe: &Path, home: &Path) -> String {
    let quote = |p: &str| p.replace('\'', "'\\''");
    match exe.strip_prefix(home) {
        Ok(rel) if !home.as_os_str().is_empty() => {
            format!("\"$HOME\"/'{}' hook 2>/dev/null || true", quote(&rel.to_string_lossy()))
        }
        _ => format!("'{}' hook 2>/dev/null || true", quote(&exe.to_string_lossy())),
    }
}

/// The events it listens to, with their matcher (None: the event has none).
///
/// Never `PermissionRequest`: Claude Code switches `CLAUDE_CODE_EVEN_MORE_DANGEROUSLY_SKIP_PERMISSIONS` off in any
/// session where a PermissionRequest hook is configured (seen on 2.1.332), and nothing Fleetlayer installs may switch
/// off an option the person enabled. A permission prompt is seen instead from `Notification` (`permission_prompt`,
/// sent once a prompt has shown for 6 seconds) with the call it's about from `PreToolUse`, and from the screen (the
/// node reads the dialog).
const EVENTS: &[(&str, Option<&str>)] = &[
    ("PreToolUse", Some("*")),
    ("Notification", Some("permission_prompt")),
    ("PostToolUse", Some("*")),
    ("PostToolUseFailure", Some("*")),
    ("PermissionDenied", Some("*")),
    ("UserPromptSubmit", None),
    ("Stop", None),
    ("SubagentStop", None),
    ("SessionEnd", None),
    // The session's model (`model.rs`): the one it starts on, and each change.
    ("SessionStart", None),
    ("PostModelSwitch", None),
];

/// Events this plugin listened to in earlier versions: installing takes its entries out of them. Kept until every node
/// has run a release from after 1 Dec 2026, so no settings file still carries the hook that switches bypass off.
const RETIRED: &[&str] = &["PermissionRequest"];

/// The socket the plugin listens on and the hook writes to: `$FLEETLAYER_CLAUDE_HOOKS_SOCKET`, else under
/// `$XDG_RUNTIME_DIR`, else `~/.local/state/fleetlayer/`.
pub fn socket_path(home: &Path) -> PathBuf {
    if let Some(p) = std::env::var_os("FLEETLAYER_CLAUDE_HOOKS_SOCKET") {
        return PathBuf::from(p);
    }
    match std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        Some(d) => PathBuf::from(d).join("fleetlayer/claude-hooks.sock"),
        None => home.join(".local/state/fleetlayer/claude-hooks.sock"),
    }
}

/// `fleetlayer-claude-code hook`: pass the event on stdin to the plugin, never failing and never printing.
pub fn run_hook() {
    let mut input = Vec::new();
    let _ = std::io::stdin().take(4 << 20).read_to_end(&mut input);
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    if let Ok(mut s) = std::os::unix::net::UnixStream::connect(socket_path(&home)) {
        let _ = s.set_write_timeout(Some(Duration::from_secs(2)));
        let line: Vec<u8> = input.into_iter().filter(|b| *b != b'\n').chain(std::iter::once(b'\n')).collect();
        let _ = s.write_all(&line);
    }
}

/// Make sure the hooks, running `command`, are in `settings` (Claude Code's `settings.json`). True when the file
/// changed.
pub fn install(settings: &Path, command: &str) -> Result<bool, String> {
    edit(settings, Some(command))
}

/// Take the plugin's hooks out of `settings` again, leaving everyone else's.
pub fn uninstall(settings: &Path) -> Result<bool, String> {
    edit(settings, None)
}

/// Whether an entry holds one of the prompt hooks. Not the plugin's own marked hooks (`managed.rs`: the basics and
/// `AskUserQuestion` hooks, whose commands end with `# fleetlayer-claude-code <name>`), which it must never take out.
fn ours(entry: &Value) -> bool {
    entry["hooks"].as_array().is_some_and(|hs| {
        hs.iter().any(|h| {
            h["command"]
                .as_str()
                .is_some_and(|c| c.contains(MARK) && c.contains(" hook") && !c.contains(crate::managed::MARK_PREFIX))
        })
    })
}

/// Claude Code's settings file, read through a symlink to the file it names (so a synced or linked settings file
/// stays linked): its real path and its JSON. None when it doesn't exist and `create` is false.
pub(crate) fn read_settings(settings: &Path, create: bool) -> Result<Option<(PathBuf, Value)>, String> {
    let path = std::fs::canonicalize(settings).unwrap_or_else(|_| settings.to_path_buf());
    match std::fs::read(&path) {
        Ok(b) => {
            let v = serde_json::from_slice(&b).map_err(|e| format!("{} isn't JSON: {e}", path.display()))?;
            Ok(Some((path, v)))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(create.then(|| (path, Value::Object(Map::new())))),
        Err(e) => Err(format!("reading {}: {e}", path.display())),
    }
}

/// The `hooks` object of a settings file's JSON, made if it's missing.
pub(crate) fn hooks_of<'a>(after: &'a mut Value, path: &Path) -> Result<&'a mut Map<String, Value>, String> {
    let root = after.as_object_mut().ok_or_else(|| format!("{} isn't a JSON object", path.display()))?;
    let hooks = root.entry("hooks").or_insert_with(|| Value::Object(Map::new()));
    hooks.as_object_mut().ok_or_else(|| format!("hooks in {} isn't an object", path.display()))
}

/// Write the settings back if they changed, dropping events left empty and a `hooks` left empty. True when written.
pub(crate) fn write_settings(path: &Path, before: &Value, mut after: Value) -> Result<bool, String> {
    if let Some(root) = after.as_object_mut() {
        if let Some(hooks) = root.get_mut("hooks").and_then(Value::as_object_mut) {
            hooks.retain(|_, v| v.as_array().is_none_or(|a| !a.is_empty()));
        }
        if root.get("hooks").and_then(Value::as_object).is_some_and(Map::is_empty) {
            root.remove("hooks");
        }
    }
    if after == *before {
        return Ok(false);
    }
    // Something else may have written the file since it was read (Claude Code itself, a sync): leave its change
    // alone, and the next pass tries again from what it wrote. A file that was missing must still be missing.
    let now = match std::fs::read(path) {
        Ok(b) => Some(serde_json::from_slice::<Value>(&b).map_err(|e| format!("{} isn't JSON: {e}", path.display()))?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("reading {}: {e}", path.display())),
    };
    let unchanged = match &now {
        Some(v) => v == before,
        None => before.as_object().is_some_and(Map::is_empty),
    };
    if !unchanged {
        return Err(format!("{} changed while it was being edited; not written", path.display()));
    }
    crate::trust::write_atomic(path, &serde_json::to_vec_pretty(&after).map_err(|e| e.to_string())?)?;
    Ok(true)
}

fn edit(settings: &Path, want: Option<&str>) -> Result<bool, String> {
    let Some((path, before)) = read_settings(settings, want.is_some())? else { return Ok(false) };
    let mut after = before.clone();
    let hooks = hooks_of(&mut after, &path)?;
    for event in RETIRED {
        if let Some(list) = hooks.get_mut(*event).and_then(Value::as_array_mut) {
            list.retain(|e| !ours(e));
        }
    }
    for (event, matcher) in EVENTS {
        let list = hooks.entry(*event).or_insert_with(|| Value::Array(vec![]));
        let list = list.as_array_mut().ok_or_else(|| format!("hooks.{event} in {} isn't a list", path.display()))?;
        list.retain(|e| !ours(e));
        if let Some(command) = want {
            let mut entry = json!({"hooks": [{"type": "command", "command": command, "async": true, "timeout": 5}]});
            if let Some(m) = matcher {
                entry["matcher"] = json!(m);
            }
            list.push(entry);
        }
    }
    write_settings(&path, &before, after)
}

/// Per session: the prompt it's blocked on and the background work it reported.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Waiting {
    pub prompt: Option<BlockedPrompt>,
    pub background: Option<Vec<BackgroundTask>>,
    /// The last prompt submitted, as a turn signal.
    pub turn: Option<Turn>,
    /// The tool call the prompt is about (`toolu_…`), when the hook named one: its result in the transcript means the
    /// prompt is gone, however it went (answered, or dismissed with Esc, which no hook reports).
    pub tool_use: Option<String>,
    /// The subagent whose tool call the prompt is about (`agent_id`), when a subagent asked: its call and result are in
    /// its own transcript, which the follower then reads too.
    pub agent: Option<String>,
}

/// A tool call `PreToolUse` reported that hasn't finished yet: what a permission prompt can be about.
#[derive(Debug, Clone, PartialEq)]
struct Pending {
    id: String,
    tool: String,
    input: Value,
    agent: Option<String>,
}

/// The most unfinished calls kept per session: calls end with a PostToolUse, a failure or a denial, but one cut off
/// (an interrupted turn) never does.
const PENDING_MOST: usize = 64;

#[derive(Debug, Default)]
pub struct Tracker {
    sessions: HashMap<String, Waiting>,
    /// Per session, the tool calls started and not finished, oldest first.
    pending: HashMap<String, std::collections::VecDeque<Pending>>,
}

impl Tracker {
    pub fn get(&self, session: &str) -> Option<&Waiting> {
        self.sessions.get(session)
    }

    /// A session's last turn from its transcript, when the hooks haven't said one: kept as if they had. True when it
    /// was taken.
    pub fn seed_turn(&mut self, session: &str, turn: Turn) -> bool {
        let w = self.sessions.entry(session.to_string()).or_default();
        if w.turn.is_some() {
            return false;
        }
        w.turn = Some(turn);
        true
    }

    /// Each session's prompt's tool call, for the transcript follower to watch for its result.
    pub fn watched(&self) -> HashMap<String, String> {
        self.sessions
            .iter()
            .filter(|(_, w)| w.prompt.is_some())
            .filter_map(|(s, w)| Some((s.clone(), w.tool_use.clone()?)))
            .collect()
    }

    /// Each session whose prompt came from a subagent: its `agent_id`.
    pub fn agents(&self) -> HashMap<String, String> {
        self.sessions
            .iter()
            .filter(|(_, w)| w.prompt.is_some())
            .filter_map(|(s, w)| Some((s.clone(), w.agent.clone()?)))
            .collect()
    }

    /// The tool call `tool_use` of session `session` has its result in the transcript: its prompt is gone. True when
    /// that cleared one.
    pub fn answered(&mut self, session: &str, tool_use: &str) -> bool {
        // Finished, however it went: a call dismissed with Esc gets no hook, so this is how it leaves the unfinished.
        if let Some(p) = self.pending.get_mut(session) {
            p.retain(|c| c.id != tool_use);
        }
        let Some(w) = self.sessions.get_mut(session) else { return false };
        if w.prompt.is_none() || w.tool_use.as_deref() != Some(tool_use) {
            return false;
        }
        w.prompt = None;
        w.tool_use = None;
        true
    }

    /// The main agent's turn ended or a new one began: none of its calls is still running (one cut off by an
    /// interrupt never reports finishing). A subagent's can be.
    fn main_calls_done(&mut self, session: &str) {
        if let Some(p) = self.pending.get_mut(session) {
            p.retain(|c| c.agent.is_some());
        }
    }

    /// One hook event. Returns the session it changed, if it changed one.
    pub fn event(&mut self, v: &Value, now: Timestamp) -> Option<String> {
        let session = v["session_id"].as_str()?.to_string();
        let event = v["hook_event_name"].as_str()?;
        let tool = v["tool_name"].as_str().unwrap_or("");
        let tool_use = v["tool_use_id"].as_str();
        let before = self.sessions.get(&session).cloned().unwrap_or_default();
        let mut w = before.clone();
        // Who the prompt is from: the event's own agent, except a notification's, which names none (its call does).
        let mut agent = v["agent_id"].as_str().map(str::to_string);
        if event == "PreToolUse"
            && let Some(id) = tool_use
        {
            let p = self.pending.entry(session.clone()).or_default();
            p.push_back(Pending {
                id: id.to_string(),
                tool: tool.to_string(),
                input: v["tool_input"].clone(),
                agent: agent.clone(),
            });
            while p.len() > PENDING_MOST {
                p.pop_front();
            }
        }
        match event {
            "PreToolUse" if tool == "AskUserQuestion" => {
                w.prompt = Some(BlockedPrompt {
                    id: tool_use.map(str::to_string).unwrap_or_else(|| made_up_id(&session, v, now)),
                    kind: PromptKind::Question,
                    at: now,
                    source: "hook".into(),
                    questions: questions(&v["tool_input"]),
                    tool: None,
                    plan: None,
                    options: vec![],
                    options_from: None,
                    asked_by: None,
                    warning: None,
                    tool_use_id: None,
                    keeps_working: false,
                });
                w.tool_use = tool_use.map(str::to_string);
            }
            "PreToolUse" if tool == "ExitPlanMode" => {
                w.prompt = Some(BlockedPrompt {
                    id: tool_use.map(str::to_string).unwrap_or_else(|| made_up_id(&session, v, now)),
                    kind: PromptKind::Plan,
                    at: now,
                    source: "hook".into(),
                    questions: vec![],
                    tool: None,
                    plan: v["tool_input"]["plan"].as_str().map(str::to_string),
                    options: vec![],
                    options_from: None,
                    asked_by: None,
                    warning: None,
                    tool_use_id: None,
                    keeps_working: false,
                });
                w.tool_use = tool_use.map(str::to_string);
            }
            // "Claude needs your permission" (2.1.333; "… to use Bash" names the tool): a permission dialog has shown for
            // 6 seconds. It's about one of the calls started and not finished (of that tool, when named); with one, the
            // prompt knows its call, so its result clears it. With several (parallel calls of one tool) it can't tell which: the node's screen reading says
            // what the dialog shows, and the prompt goes when the dialog does.
            "Notification" if v["notification_type"] == "permission_prompt" => {
                let asked = v["message"].as_str().and_then(|m| m.rsplit_once(" to use ")).map(|(_, t)| t.trim());
                let calls: Vec<&Pending> = self
                    .pending
                    .get(&session)
                    .into_iter()
                    .flatten()
                    .filter(|c| asked.is_none_or(|t| c.tool == t))
                    .collect();
                // A question or a plan showing is a dialog of its own; the prompt already raised for this call stays.
                let showing = w.prompt.as_ref().is_some_and(|p| {
                    p.kind != PromptKind::Permission
                        || (w.tool_use.is_some() && calls.len() == 1 && w.tool_use.as_deref() == Some(&calls[0].id))
                });
                if !showing {
                    let one = (calls.len() == 1).then(|| calls[0].clone());
                    let name = one.as_ref().map(|c| c.tool.clone()).or(asked.map(str::to_string)).unwrap_or_default();
                    let input = one.as_ref().map(|c| capped(&c.input)).unwrap_or(Value::Null);
                    w.prompt = Some(BlockedPrompt {
                        id: one.as_ref().map(|c| c.id.clone()).unwrap_or_else(|| made_up_id(&session, v, now)),
                        kind: PromptKind::Permission,
                        at: now,
                        source: "hook".into(),
                        questions: vec![],
                        tool: (!name.is_empty()).then(|| PromptTool { name, input, ..Default::default() }),
                        plan: None,
                        options: vec![],
                        options_from: None,
                        asked_by: None,
                        warning: None,
                        tool_use_id: one.as_ref().map(|c| c.id.clone()),
                        keeps_working: false,
                    });
                    w.tool_use = one.as_ref().map(|c| c.id.clone());
                    agent = one.and_then(|c| c.agent);
                }
            }
            "PostToolUse" | "PostToolUseFailure" | "PermissionDenied" => {
                if let Some(id) = tool_use
                    && let Some(p) = self.pending.get_mut(&session)
                {
                    p.retain(|c| c.id != id);
                }
                // Only that prompt's own call, by its id. Another call of the same tool (a subagent's, allowed without
                // asking) never clears it, and a permission prompt whose call couldn't be told is left to the screen.
                let done = w.prompt.as_ref().is_some_and(|p| {
                    let known = w.tool_use.as_deref().or((p.kind != PromptKind::Permission).then_some(p.id.as_str()));
                    matches!((known, tool_use), (Some(k), Some(t)) if k == t)
                });
                if done {
                    w.prompt = None;
                }
            }
            // A new turn or the end of one takes the main agent's prompt with it, never a subagent's: a background or
            // fork agent can still be asking after the main agent has stopped.
            "UserPromptSubmit" => {
                self.main_calls_done(&session);
                if main_agents(&w) {
                    w.prompt = None;
                }
                w.turn = Some(turn_of(v["prompt"].as_str().unwrap_or(""), now));
            }
            "Stop" => {
                self.main_calls_done(&session);
                if main_agents(&w) {
                    w.prompt = None;
                }
                w.background = Some(background(&v["background_tasks"]));
            }
            // A subagent ended: none of its calls is still running, and no dialog of its can still show.
            "SubagentStop" => {
                if let Some(a) = v["agent_id"].as_str() {
                    if let Some(p) = self.pending.get_mut(&session) {
                        p.retain(|c| c.agent.as_deref() != Some(a));
                    }
                    if w.agent.as_deref() == Some(a) {
                        w.prompt = None;
                    }
                }
            }
            "SessionEnd" => {
                self.sessions.remove(&session);
                self.pending.remove(&session);
                return (before != Waiting::default()).then_some(session);
            }
            _ => {}
        }
        if w.prompt != before.prompt && w.prompt.is_some() {
            w.agent = agent;
        }
        if w.prompt.is_none() {
            w.tool_use = None;
            w.agent = None;
        }
        if w == before {
            return None;
        }
        self.sessions.insert(session.clone(), w);
        Some(session)
    }
}

/// Whether the prompt showing is known to be the main agent's, so its turn ending (Stop, or a new prompt) takes it: a
/// question, a plan, or a permission prompt whose call the main agent made. A permission prompt whose call couldn't
/// be told (the notification named none, or several calls were running) may be a subagent's: the screen clears it.
fn main_agents(w: &Waiting) -> bool {
    w.agent.is_none() && w.prompt.as_ref().is_some_and(|p| p.kind != PromptKind::Permission || w.tool_use.is_some())
}

/// How much of a transcript's end `last_turn` reads.
const LAST_TURN_TAIL: u64 = 2 << 20;

/// The last turn a transcript records, for a session whose hooks this plugin hasn't heard since it started (a node
/// or plugin restart, a session started before the hooks were installed): the last prompt record (a `user` record
/// that isn't a tool's result, or a message queued mid-turn), with its time, and what started it as `turn_of` reads it
/// (a background task's notice, a session's message, a person typing).
pub fn last_turn(path: &Path) -> Option<Turn> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(LAST_TURN_TAIL))).ok()?;
    let mut tail = Vec::new();
    f.read_to_end(&mut tail).ok()?;
    let text = String::from_utf8_lossy(&tail);
    text.lines().rev().find_map(|line| {
        let r: Value = serde_json::from_str(line).ok()?;
        let at = r["timestamp"].as_str()?.parse::<Timestamp>().ok()?;
        let (origin, meta, content) = match r["type"].as_str()? {
            "user" if r["isCompactSummary"] != true => (&r["origin"], &r["isMeta"], &r["message"]["content"]),
            "attachment" if r["attachment"]["type"] == "queued_command" => {
                let a = &r["attachment"];
                (&a["origin"], &a["isMeta"], &a["prompt"])
            }
            _ => return None,
        };
        let origin = origin["kind"].as_str();
        let text = match content {
            Value::String(t) => t.clone(),
            Value::Array(blocks) => {
                if blocks.iter().any(|b| b["type"] == "tool_result") {
                    return None;
                }
                blocks.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n")
            }
            _ => return None,
        };
        match origin {
            Some("task-notification") => {
                Some(Turn { cause: TurnCause::Unknown, at, from: None, detail: Some("background".into()) })
            }
            Some("peer") => Some(turn_of(&text, at)),
            _ if *meta == true => None,
            _ => Some(turn_of(&text, at)),
        }
    })
}

/// The question or plan a transcript shows waiting for its answer, as the `PreToolUse` event that raised it, with its
/// time: the main agent's last `AskUserQuestion` or `ExitPlanMode` call with no result after it, and nothing the
/// agent said since. For a session whose hooks this plugin hasn't heard since it started: the tracker keeps prompts
/// only in memory, so a node or plugin restart while a question shows (a deploy) would lose it while the screen still
/// says the session is blocked. A permission prompt isn't recovered (an unfinished call can just be running): the
/// screen tells those.
pub fn unanswered(path: &Path, session: &str) -> Option<(Value, Timestamp)> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(LAST_TURN_TAIL))).ok()?;
    let mut tail = Vec::new();
    f.read_to_end(&mut tail).ok()?;
    let text = String::from_utf8_lossy(&tail);
    let mut answered: std::collections::HashSet<String> = std::collections::HashSet::new();
    for line in text.lines().rev() {
        let Ok(r) = serde_json::from_str::<Value>(line) else { continue };
        if r["isSidechain"] == true {
            continue;
        }
        let blocks = r["message"]["content"].as_array();
        match r["type"].as_str() {
            Some("user") => {
                let results: Vec<&str> = blocks
                    .into_iter()
                    .flatten()
                    .filter(|b| b["type"] == "tool_result")
                    .filter_map(|b| b["tool_use_id"].as_str())
                    .collect();
                // A prompt typed or delivered since: whatever was asked before has been dealt with.
                if results.is_empty() && r["isMeta"] != true && r["isCompactSummary"] != true {
                    return None;
                }
                answered.extend(results.into_iter().map(str::to_string));
            }
            Some("assistant") => {
                let at = r["timestamp"].as_str()?.parse::<Timestamp>().ok()?;
                let call = blocks.into_iter().flatten().rev().find(|b| {
                    b["type"] == "tool_use" && matches!(b["name"].as_str(), Some("AskUserQuestion" | "ExitPlanMode"))
                });
                let call = call.filter(|b| b["id"].as_str().is_some_and(|id| !answered.contains(id)))?;
                // Any other call in it still running, or text after a finished one: the asking call is the last thing.
                return Some((
                    json!({"session_id": session, "hook_event_name": "PreToolUse", "tool_name": call["name"],
                        "tool_use_id": call["id"], "tool_input": call["input"]}),
                    at,
                ));
            }
            _ => {}
        }
    }
    None
}

/// What a submitted prompt's text says started the turn: background work's notice, a message delivered as text (a
/// session's, or one typed in by a messaging tool), or else a person typing.
pub fn turn_of(prompt: &str, at: Timestamp) -> Turn {
    let text = prompt.trim_start();
    if text.starts_with("<task-notification") {
        return Turn { cause: TurnCause::Unknown, at, from: None, detail: Some("background".into()) };
    }
    if let Some(rest) = text.split_once("<cross-session-message").map(|(_, r)| r) {
        // Fleetlayer names a message's sender `<label> via Fleetlayer`; the turn is from the label.
        let from = rest
            .split_once("from-name=\"")
            .and_then(|(_, r)| r.split_once('"'))
            .map(|(n, _)| n.strip_suffix(" via Fleetlayer").unwrap_or(n).to_string());
        return Turn { cause: TurnCause::Message, at, from, detail: Some("message".into()) };
    }
    // "Message from <sender> via <tool>:" on its first line.
    let first = text.lines().next().unwrap_or("");
    if let Some(from) = first.strip_prefix("Message from ").and_then(|r| r.rsplit_once(" via ")).map(|(f, _)| f)
        && first.ends_with(':')
    {
        return Turn { cause: TurnCause::Message, at, from: Some(from.into()), detail: Some("message".into()) };
    }
    Turn { cause: TurnCause::Person, at, from: None, detail: Some("typed".into()) }
}

/// The most of a permission prompt's tool input passed on, as JSON bytes: it reaches the control plane and everyone
/// who may read the session.
pub const TOOL_INPUT_MAX: usize = 2048;

/// A tool input cut to [`TOOL_INPUT_MAX`]: `{"truncated": true, "preview": "<the start of its JSON>"}` when longer.
fn capped(input: &Value) -> Value {
    let text = input.to_string();
    if text.len() <= TOOL_INPUT_MAX {
        return input.clone();
    }
    let mut end = TOOL_INPUT_MAX - 64;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    json!({"truncated": true, "preview": &text[..end]})
}

/// An ID for a prompt the hook gives none for: new for every prompt.
fn made_up_id(session: &str, v: &Value, now: Timestamp) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    session.hash(&mut h);
    v["tool_name"].as_str().hash(&mut h);
    v["tool_input"].to_string().hash(&mut h);
    now.as_nanosecond().hash(&mut h);
    format!("p-{:016x}", h.finish())
}

/// `AskUserQuestion`'s questions, its options numbered as Claude Code shows them, then "Type something". A question
/// whose options have previews has no "Type something" row (notes instead, which aren't answered from here), so no
/// `other` (2.1.337).
fn questions(input: &Value) -> Vec<PromptQuestion> {
    input["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|q| {
            let options: Vec<PromptOption> = q["options"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .map(|(i, o)| PromptOption {
                    n: i as u32 + 1,
                    label: o["label"].as_str().unwrap_or("").to_string(),
                    description: o["description"].as_str().map(str::to_string),
                    preview: o["preview"].as_str().filter(|p| !p.trim().is_empty()).map(str::to_string),
                })
                .collect();
            PromptQuestion {
                header: q["header"].as_str().unwrap_or("").to_string(),
                question: q["question"].as_str().unwrap_or("").to_string(),
                multi_select: q["multiSelect"].as_bool().unwrap_or(false),
                other: options.iter().all(|o| o.preview.is_none()).then_some(options.len() as u32 + 1),
                options,
            }
        })
        .collect()
}

/// Stop's `background_tasks`, the ones still going.
fn background(tasks: &Value) -> Vec<BackgroundTask> {
    tasks
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["status"].as_str().is_none_or(|s| matches!(s, "running" | "pending" | "in_progress")))
        .map(|t| BackgroundTask {
            kind: t["type"].as_str().unwrap_or("task").to_string(),
            id: t["id"].as_str().map(str::to_string).unwrap_or_else(|| t["id"].to_string()),
            description: t["description"].as_str().or(t["command"].as_str()).map(str::to_string),
            status: t["status"].as_str().map(str::to_string),
        })
        .collect()
}

#[cfg(test)]
mod tests {

    /// A question's tool call is kept with it, so its result in the transcript can clear it: how one dismissed with
    /// Esc (which no hook reports) goes.
    #[test]
    fn a_prompts_tool_call_is_kept_and_its_result_clears_it() {
        let now = Timestamp::now();
        let mut t = Tracker::default();
        let ask = json!({"session_id": "s", "hook_event_name": "PreToolUse", "tool_name": "AskUserQuestion",
            "tool_use_id": "toolu_1", "tool_input": {"questions": []}});
        assert_eq!(t.event(&ask, now), Some("s".into()));
        assert_eq!(t.watched().get("s").map(String::as_str), Some("toolu_1"));
        assert!(!t.answered("s", "toolu_9"), "another call's result");
        assert!(t.get("s").unwrap().prompt.is_some());
        assert!(t.answered("s", "toolu_1"));
        assert!(t.get("s").unwrap().prompt.is_none());
        assert!(t.watched().is_empty());
        assert!(!t.answered("s", "toolu_1"), "once");
    }

    use super::*;

    fn ev(event: &str, extra: Value) -> Value {
        let mut v = json!({"session_id": "s1", "hook_event_name": event});
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        v
    }

    #[test]
    fn a_submitted_prompt_says_what_started_the_turn() {
        let now = Timestamp::now();
        let t = turn_of("fix the build please", now);
        assert_eq!((t.cause, t.detail.as_deref()), (TurnCause::Person, Some("typed")));
        let t = turn_of("<task-notification>\n<task-id>x</task-id>", now);
        assert_eq!((t.cause, t.detail.as_deref()), (TurnCause::Unknown, Some("background")));
        let t = turn_of(
            "Another Claude session sent a message:\n<cross-session-message from-name=\"ci (laptop)\">\nMessage from ci",
            now,
        );
        assert_eq!((t.cause, t.from.as_deref()), (TurnCause::Message, Some("ci (laptop)")));
        let t = turn_of("<cross-session-message from-name=\"ci (laptop) via Fleetlayer\">\ngreen", now);
        assert_eq!((t.cause, t.from.as_deref()), (TurnCause::Message, Some("ci (laptop)")), "Fleetlayer's suffix");
        let t = turn_of("Message from overseer (agents) via Quietdeck:\n\nlook at this", now);
        assert_eq!((t.cause, t.from.as_deref()), (TurnCause::Message, Some("overseer (agents)")));
        assert_eq!(turn_of("Message from me via email: hi", now).cause, TurnCause::Person, "not a header line");
        let mut tr = Tracker::default();
        assert!(tr.event(&ev("UserPromptSubmit", json!({"prompt": "go"})), now).is_some());
        assert_eq!(tr.get("s1").unwrap().turn.as_ref().unwrap().cause, TurnCause::Person);
    }

    #[test]
    fn a_question_shows_until_its_tool_finishes() {
        let mut t = Tracker::default();
        let now = Timestamp::now();
        let ask = ev(
            "PreToolUse",
            json!({"tool_name": "AskUserQuestion", "tool_use_id": "toolu_1", "tool_input": {"questions": [
                {"question": "Which colour?", "header": "Colour", "options": [{"label": "Red", "description": "r", "preview": "[ red ]"}, {"label": "Blue"}]},
                {"question": "Which sizes?", "header": "Sizes", "multiSelect": true, "options": [{"label": "S"}, {"label": "M"}]}
            ]}}),
        );
        assert_eq!(t.event(&ask, now).as_deref(), Some("s1"));
        let p = t.get("s1").unwrap().prompt.clone().unwrap();
        assert_eq!((p.id.as_str(), p.kind, p.source.as_str()), ("toolu_1", PromptKind::Question, "hook"));
        assert_eq!(
            p.questions[0].options[1],
            PromptOption { n: 2, label: "Blue".into(), description: None, preview: None }
        );
        // Beside previews there's no "Type something" row.
        assert_eq!((p.questions[0].other, p.questions[1].other, p.questions[1].multi_select), (None, Some(3), true));
        assert_eq!(p.questions[0].options[0].preview.as_deref(), Some("[ red ]"));
        // Another tool's PostToolUse doesn't clear it.
        assert_eq!(t.event(&ev("PostToolUse", json!({"tool_name": "Read", "tool_use_id": "toolu_0"})), now), None);
        assert!(
            t.event(&ev("PostToolUse", json!({"tool_name": "AskUserQuestion", "tool_use_id": "toolu_1"})), now)
                .is_some()
        );
        assert_eq!(t.get("s1").unwrap().prompt, None);
    }

    #[test]
    fn a_plan_clears_when_its_turn_ends() {
        let mut t = Tracker::default();
        let now = Timestamp::now();
        let plan = ev(
            "PreToolUse",
            json!({"tool_name": "ExitPlanMode", "tool_use_id": "toolu_p", "tool_input": {"plan": "1. Do it"}}),
        );
        t.event(&plan, now);
        let p = t.get("s1").unwrap().prompt.clone().unwrap();
        assert_eq!((p.kind, p.plan.as_deref()), (PromptKind::Plan, Some("1. Do it")));
        t.event(
            &ev(
                "Stop",
                json!({"background_tasks": [
                    {"id": "b1", "type": "bash", "status": "running", "description": "cargo test"},
                    {"id": "b2", "type": "agent", "status": "completed"}
                ]}),
            ),
            now,
        );
        let w = t.get("s1").unwrap();
        assert_eq!(w.prompt, None);
        assert_eq!(w.background.as_ref().unwrap().len(), 1);
        assert_eq!(w.background.as_ref().unwrap()[0].description.as_deref(), Some("cargo test"));
        assert!(t.event(&ev("SessionEnd", json!({"reason": "other"})), now).is_some());
        assert!(t.get("s1").is_none());
    }

    #[test]
    fn installing_keeps_every_other_hook_and_runs_twice_to_the_same_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("settings.json");
        let theirs = json!({"theme": "dark", "hooks": {"PreToolUse": [
            {"matcher": "Bash", "hooks": [{"type": "command", "command": "/usr/local/bin/guard", "timeout": 15}]}
        ]}});
        std::fs::write(&p, serde_json::to_vec(&theirs).unwrap()).unwrap();
        let home = Path::new("/home/a");
        let cmd = command(Path::new("/opt/fleet layer/bin/fleetlayer-claude-code"), home);
        assert_eq!(cmd, "'/opt/fleet layer/bin/fleetlayer-claude-code' hook 2>/dev/null || true");
        assert!(install(&p, &cmd).unwrap());
        let v: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        assert_eq!(v["theme"], "dark");
        let pre = v["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(pre.len(), 2);
        assert_eq!(pre[0]["hooks"][0]["command"], "/usr/local/bin/guard");
        assert_eq!(pre[1]["matcher"], "*");
        assert_eq!(v["hooks"]["Notification"][0]["matcher"], "permission_prompt");
        assert!(v["hooks"].get("PermissionRequest").is_none(), "never a PermissionRequest hook");
        assert_eq!(pre[1]["hooks"][0]["async"], true);
        assert!(v["hooks"]["Stop"][0].get("matcher").is_none());
        assert_eq!(pre[1]["hooks"][0]["command"], cmd);
        assert!(!install(&p, &cmd).unwrap(), "already there: unchanged");
        // A moved binary replaces its own hooks, not anyone else's.
        assert!(install(&p, &command(Path::new("/usr/local/bin/fleetlayer-claude-code"), home)).unwrap());
        let v: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        assert_eq!(v["hooks"]["PreToolUse"].as_array().unwrap().len(), 2);
        assert!(uninstall(&p).unwrap());
        let v: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        assert_eq!(v, theirs, "back to exactly what it was");
    }

    /// An install over an older one takes out its PermissionRequest hook (which switches off Claude Code's
    /// CLAUDE_CODE_EVEN_MORE_DANGEROUSLY_SKIP_PERMISSIONS), leaving anyone else's.
    #[test]
    fn installing_takes_out_the_old_permission_request_hook() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("settings.json");
        let cmd = command(Path::new("/opt/fl/fleetlayer-claude-code"), Path::new("/home/a"));
        let old = json!({"hooks": {"PermissionRequest": [
            {"matcher": "*", "hooks": [{"type": "command", "command": cmd, "async": true, "timeout": 5}]},
            {"matcher": "Bash", "hooks": [{"type": "command", "command": "/usr/local/bin/their-approver"}]}
        ]}});
        std::fs::write(&p, serde_json::to_vec(&old).unwrap()).unwrap();
        assert!(install(&p, &cmd).unwrap());
        let v: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        let left = v["hooks"]["PermissionRequest"].as_array().unwrap();
        assert_eq!((left.len(), &left[0]["hooks"][0]["command"]), (1, &json!("/usr/local/bin/their-approver")));
        // Only ours: without theirs, the event goes altogether.
        std::fs::write(
            &p,
            serde_json::to_vec(&json!({"hooks": {"PermissionRequest": [old["hooks"]["PermissionRequest"][0]]}}))
                .unwrap(),
        )
        .unwrap();
        install(&p, &cmd).unwrap();
        let v: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        assert!(v["hooks"].get("PermissionRequest").is_none());
    }

    fn pre(id: &str, cmd: &str, agent: Option<&str>) -> Value {
        let mut v = json!({"session_id": "s", "hook_event_name": "PreToolUse", "tool_name": "Bash",
            "tool_use_id": id, "tool_input": {"command": cmd}});
        if let Some(a) = agent {
            v["agent_id"] = json!(a);
        }
        v
    }

    fn asks(tool: &str) -> Value {
        json!({"session_id": "s", "hook_event_name": "Notification", "notification_type": "permission_prompt",
            "message": format!("Claude needs your permission to use {tool}")})
    }

    /// A permission prompt from the notification: about the one call of that tool started and not finished, so it
    /// knows that call (and the subagent that made it), and that call's result clears it.
    #[test]
    fn a_notification_names_the_one_unfinished_call_of_its_tool() {
        let now = Timestamp::now();
        let mut t = Tracker::default();
        t.event(&pre("toolu_r", "ls", None), now);
        t.event(&json!({"session_id": "s", "hook_event_name": "PostToolUse", "tool_name": "Bash", "tool_use_id": "toolu_r"}), now);
        t.event(&pre("toolu_1", "touch sub.txt", Some("a1")), now);
        t.event(
            &json!({"session_id": "s", "hook_event_name": "PreToolUse", "tool_name": "Read", "tool_use_id": "toolu_2"}),
            now,
        );
        assert_eq!(t.event(&asks("Bash"), now).as_deref(), Some("s"));
        let w = t.get("s").unwrap();
        let p = w.prompt.clone().unwrap();
        assert_eq!(
            (p.id.as_str(), p.kind, p.tool.as_ref().unwrap().input["command"].as_str()),
            ("toolu_1", PromptKind::Permission, Some("touch sub.txt"))
        );
        assert_eq!((w.tool_use.as_deref(), w.agent.as_deref()), (Some("toolu_1"), Some("a1")));
        assert_eq!(t.watched().get("s").map(String::as_str), Some("toolu_1"), "its result in the transcript clears it");
        assert_eq!(t.event(&asks("Bash"), now), None, "the same dialog notified again: unchanged");
        t.event(&json!({"session_id": "s", "hook_event_name": "PostToolUse", "tool_name": "Read", "tool_use_id": "toolu_2"}), now);
        assert!(t.get("s").unwrap().prompt.is_some(), "another call's result");
        t.event(&json!({"session_id": "s", "hook_event_name": "PostToolUse", "tool_name": "Bash", "tool_use_id": "toolu_1", "agent_id": "a1"}), now);
        assert!(t.get("s").unwrap().prompt.is_none());
    }

    /// Several unfinished calls of the tool (parallel calls): the prompt can't say which, so no call's result clears
    /// it (the screen reading does, when the dialog goes).
    #[test]
    fn with_several_unfinished_calls_no_call_is_guessed() {
        let now = Timestamp::now();
        let mut t = Tracker::default();
        t.event(&pre("toolu_1", "cargo test", None), now);
        t.event(&pre("toolu_2", "cargo build", None), now);
        t.event(&asks("Bash"), now);
        let w = t.get("s").unwrap();
        let p = w.prompt.clone().unwrap();
        assert_eq!((p.tool.as_ref().unwrap().name.as_str(), &p.tool.as_ref().unwrap().input), ("Bash", &Value::Null));
        assert_eq!(w.tool_use, None);
        assert!(p.id.starts_with("p-"));
        t.event(&json!({"session_id": "s", "hook_event_name": "PostToolUse", "tool_name": "Bash", "tool_use_id": "toolu_1", "tool_input": {"command": "cargo test"}}), now);
        assert!(t.get("s").unwrap().prompt.is_some());
    }

    /// A prompt whose call couldn't be told may be a subagent's: neither the main agent's Stop nor a new turn (a
    /// task's notification finishing another subagent) takes it. The screen does, when its dialog goes.
    #[test]
    fn a_prompt_without_its_call_outlives_the_turn() {
        let now = Timestamp::now();
        let mut t = Tracker::default();
        t.event(&pre("toolu_1", "cargo build", Some("a1")), now);
        t.event(&pre("toolu_2", "rm -rf ./target", Some("a2")), now);
        t.event(&asks("Bash"), now);
        assert_eq!(t.get("s").unwrap().prompt.as_ref().unwrap().tool_use_id, None);
        t.event(&json!({"session_id": "s", "hook_event_name": "PostToolUse", "tool_name": "Bash", "tool_use_id": "toolu_1", "agent_id": "a1"}), now);
        t.event(
            &json!({"session_id": "s", "hook_event_name": "UserPromptSubmit", "prompt": "<task-notification>…"}),
            now,
        );
        t.event(&json!({"session_id": "s", "hook_event_name": "Stop", "background_tasks": []}), now);
        assert!(t.get("s").unwrap().prompt.is_some());
    }

    /// A subagent that ends takes its unfinished calls with it (one dismissed with Esc reports nothing else), so a
    /// later prompt isn't held ambiguous by them, and its own prompt goes.
    #[test]
    fn a_subagents_end_takes_its_calls_and_its_prompt() {
        let now = Timestamp::now();
        let mut t = Tracker::default();
        t.event(&pre("toolu_1", "touch a", Some("a1")), now);
        t.event(&pre("toolu_2", "touch b", Some("a2")), now);
        t.event(&asks("Bash"), now);
        t.event(&json!({"session_id": "s", "hook_event_name": "SubagentStop", "agent_id": "a1"}), now);
        // a2 now asks again: one unfinished call, so it's known.
        t.event(&json!({"session_id": "s", "hook_event_name": "PermissionDenied", "tool_name": "Bash", "tool_use_id": "toolu_2"}), now);
        t.event(&pre("toolu_3", "touch b", Some("a2")), now);
        t.event(&asks("Bash"), now + jiff::SignedDuration::from_secs(1));
        let w = t.get("s").unwrap();
        assert_eq!((w.tool_use.as_deref(), w.agent.as_deref()), (Some("toolu_3"), Some("a2")));
        assert_eq!(w.prompt.as_ref().unwrap().tool_use_id.as_deref(), Some("toolu_3"));
        t.event(&json!({"session_id": "s", "hook_event_name": "SubagentStop", "agent_id": "a2"}), now);
        assert!(t.get("s").unwrap().prompt.is_none());
    }

    /// A subagent's or fork agent's prompt outlives the main agent's turn: neither its Stop nor a new prompt takes it.
    /// The main agent's own prompt goes with them, as before.
    #[test]
    fn a_subagents_prompt_outlives_the_main_agents_stop() {
        let now = Timestamp::now();
        let mut t = Tracker::default();
        t.event(&pre("toolu_1", "touch sub.txt", Some("a1")), now);
        t.event(&asks("Bash"), now);
        t.event(&json!({"session_id": "s", "hook_event_name": "Stop", "background_tasks": []}), now);
        assert_eq!(t.get("s").unwrap().prompt.as_ref().map(|p| p.id.as_str()), Some("toolu_1"));
        t.event(&json!({"session_id": "s", "hook_event_name": "UserPromptSubmit", "prompt": "what's up?"}), now);
        assert!(t.get("s").unwrap().prompt.is_some());
        t.event(&json!({"session_id": "s", "hook_event_name": "PermissionDenied", "tool_name": "Bash", "tool_use_id": "toolu_1"}), now);
        assert!(t.get("s").unwrap().prompt.is_none());
        // The main agent's.
        t.event(&pre("toolu_3", "touch main.txt", None), now);
        t.event(&asks("Bash"), now);
        assert!(t.get("s").unwrap().prompt.is_some());
        t.event(&json!({"session_id": "s", "hook_event_name": "Stop", "background_tasks": []}), now);
        assert!(t.get("s").unwrap().prompt.is_none());
    }

    /// The events Claude Code 2.1.333 really sent in default mode (captured with these hooks, 1 Dec 2026): the
    /// notification says only "Claude needs your permission", 6 seconds after the call's PreToolUse. A background
    /// subagent asked after the main agent's Stop, and its dismissal (Esc) fired no hook: its prompt stayed through the
    /// next turn until its result showed in the subagent's transcript.
    #[test]
    fn real_default_mode_sequences() {
        let t0 = Timestamp::now();
        let at = |s: i64| t0 + jiff::SignedDuration::from_secs(s);
        let e = |name: &str, extra: Value| {
            let mut v = json!({"session_id": "s", "hook_event_name": name});
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            v
        };
        let notified = e(
            "Notification",
            json!({"message": "Claude needs your permission", "notification_type": "permission_prompt"}),
        );
        let mut t = Tracker::default();
        t.event(&e("UserPromptSubmit", json!({"prompt": "Use the Agent tool…"})), at(0));
        t.event(&e("PreToolUse", json!({"tool_name": "Agent", "tool_use_id": "toolu_ag", "tool_input": {}})), at(4));
        t.event(&e("PostToolUse", json!({"tool_name": "Agent", "tool_use_id": "toolu_ag"})), at(4));
        t.event(&e("Stop", json!({"background_tasks": []})), at(6));
        t.event(
            &e(
                "PreToolUse",
                json!({"tool_name": "Bash", "tool_use_id": "toolu_sub", "agent_id": "a7127821",
            "tool_input": {"command": "touch sub-accept.txt"}}),
            ),
            at(7),
        );
        t.event(&notified, at(13));
        let w = t.get("s").unwrap();
        assert_eq!((w.tool_use.as_deref(), w.agent.as_deref()), (Some("toolu_sub"), Some("a7127821")));
        assert_eq!(t.agents().get("s").map(String::as_str), Some("a7127821"), "followed in its own transcript");
        // Esc: no hook. The task notification's turn starts and stops; the prompt stays until its result is read.
        t.event(&e("UserPromptSubmit", json!({"prompt": "<task-notification>…"})), at(61));
        t.event(&e("Stop", json!({"background_tasks": []})), at(65));
        assert!(t.get("s").unwrap().prompt.is_some());
        assert!(t.answered("s", "toolu_sub"));

        t.event(&e("UserPromptSubmit", json!({"prompt": "Run exactly this bash command…"})), at(82));
        t.event(&e("PreToolUse", json!({"tool_name": "Bash", "tool_use_id": "toolu_main", "tool_input": {"command": "touch main-accept.txt"}})), at(84));
        t.event(&notified, at(90));
        assert_eq!(t.get("s").unwrap().prompt.as_ref().unwrap().id, "toolu_main");
        t.event(&e("PostToolUse", json!({"tool_name": "Bash", "tool_use_id": "toolu_main"})), at(98));
        assert!(t.get("s").unwrap().prompt.is_none());
    }

    /// A session's last turn, from its transcript: the last prompt record, never a tool's result or a reminder.
    #[test]
    fn the_last_turn_is_read_from_the_transcript() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.jsonl");
        let lines = [
            json!({"type": "user", "timestamp": "2026-12-01T00:00:00Z", "message": {"content": "fix the build"}}),
            json!({"type": "assistant", "timestamp": "2026-12-01T00:00:05Z", "message": {"content": [{"type": "text", "text": "on it"}]}}),
            json!({"type": "user", "timestamp": "2026-12-01T00:00:09Z", "message": {"content": [{"type": "tool_result", "tool_use_id": "t", "content": "ok"}]}}),
            json!({"type": "user", "timestamp": "2026-12-01T00:00:10Z", "isMeta": true, "message": {"content": "<system-reminder>x</system-reminder>"}}),
        ];
        let write = |ls: &[Value]| std::fs::write(&p, ls.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
        write(&lines);
        let t = last_turn(&p).unwrap();
        assert_eq!((t.cause, t.at.to_string().as_str()), (TurnCause::Person, "2026-12-01T00:00:00Z"));
        let mut more = lines.to_vec();
        more.push(json!({"type": "attachment", "timestamp": "2026-12-01T00:01:00Z", "attachment": {"type": "queued_command",
            "isMeta": true, "origin": {"kind": "peer"}, "prompt": "<cross-session-message from-name=\"ci (laptop) via Fleetlayer\">\ngreen\n</cross-session-message>"}}));
        write(&more);
        let t = last_turn(&p).unwrap();
        assert_eq!((t.cause, t.from.as_deref()), (TurnCause::Message, Some("ci (laptop)")));
        more.push(json!({"type": "user", "timestamp": "2026-12-01T00:02:00Z", "origin": {"kind": "task-notification"}, "message": {"content": "<task-notification>…"}}));
        write(&more);
        assert_eq!(last_turn(&p).unwrap().detail.as_deref(), Some("background"));
        // Seeded only where the hooks haven't said a turn.
        let mut tr = Tracker::default();
        assert!(tr.seed_turn("s", last_turn(&p).unwrap()));
        assert!(!tr.seed_turn("s", turn_of("again", Timestamp::now())));
    }

    /// A question or a plan showing is its own dialog: a permission notification doesn't replace it.
    #[test]
    fn a_notification_never_replaces_a_question() {
        let now = Timestamp::now();
        let mut t = Tracker::default();
        t.event(
            &json!({"session_id": "s", "hook_event_name": "PreToolUse", "tool_name": "AskUserQuestion",
            "tool_use_id": "toolu_q", "tool_input": {"questions": []}}),
            now,
        );
        assert_eq!(t.event(&asks("AskUserQuestion"), now), None);
        assert_eq!(t.get("s").unwrap().prompt.as_ref().unwrap().kind, PromptKind::Question);
    }

    #[test]
    fn a_linked_settings_file_stays_linked() {
        let d = tempfile::tempdir().unwrap();
        let real = d.path().join("real.json");
        std::fs::write(&real, "{}").unwrap();
        let link = d.path().join("settings.json");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        install(&link, &command(Path::new("/x/fleetlayer-claude-code"), Path::new("/home/a"))).unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        let v: Value = serde_json::from_slice(&std::fs::read(&real).unwrap()).unwrap();
        assert!(v["hooks"]["Stop"].is_array());
    }

    /// The command never depends on the session's PATH: it's absolute, or anchored at `$HOME`. An older bare entry is
    /// replaced on upgrade.
    #[test]
    fn the_command_is_absolute_or_home_anchored_and_replaces_the_old_bare_one() {
        let home = Path::new("/home/a");
        let under = command(Path::new("/home/a/.local/bin/fleetlayer-claude-code"), home);
        assert_eq!(under, "\"$HOME\"/'.local/bin/fleetlayer-claude-code' hook 2>/dev/null || true");
        for c in [under.clone(), command(Path::new("/usr/local/bin/fleetlayer-claude-code"), home)] {
            assert!(c.starts_with("'/") || c.starts_with("\"$HOME\"/"), "{c}");
        }
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("settings.json");
        let old = json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "fleetlayer-claude-code hook 2>/dev/null || true"}]}]}});
        std::fs::write(&p, serde_json::to_vec(&old).unwrap()).unwrap();
        install(&p, &under).unwrap();
        let v: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        let stop = v["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop.len(), 1);
        assert_eq!(stop[0]["hooks"][0]["command"], under);
    }

    #[test]
    fn a_long_tool_input_is_cut() {
        let long = json!({"command": "x".repeat(5000)});
        let c = capped(&long);
        assert_eq!(c["truncated"], true);
        assert!(c.to_string().len() <= TOOL_INPUT_MAX);
        assert_eq!(capped(&json!({"command": "ls"})), json!({"command": "ls"}));
    }

    /// `a` holds everything `want` says: objects key by key, arrays item by item, anything else equal.
    fn holds(a: &Value, want: &Value) -> bool {
        match (a, want) {
            (Value::Object(a), Value::Object(w)) => w.iter().all(|(k, v)| a.get(k).is_some_and(|x| holds(x, v))),
            (Value::Array(a), Value::Array(w)) => a.len() == w.len() && a.iter().zip(w).all(|(x, v)| holds(x, v)),
            _ => a == want,
        }
    }

    /// Every prompt form Claude Code shows (fixtures/prompts, read off 2.1.337 with made-up words): its hooks, in
    /// order, raise the prompt the fixture expects. The node's keys and the app's answers are tested against the same
    /// files.
    #[test]
    fn every_prompt_form_is_captured_from_its_hooks() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/prompts");
        let mut seen = 0;
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let f: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            let mut t = Tracker::default();
            let now = Timestamp::now();
            for h in f["hooks"].as_array().unwrap() {
                t.event(h, now);
            }
            let p = t.get("s").and_then(|w| w.prompt.clone()).unwrap_or_else(|| panic!("{path:?}: no prompt"));
            let got = serde_json::to_value(&p).unwrap();
            assert!(holds(&got, &f["prompt"]), "{path:?}:\n got {got:#}\n want {:#}", f["prompt"]);
            assert_eq!(p.id, f["hooks"][0]["tool_use_id"].as_str().unwrap(), "{path:?}");
            seen += 1;
        }
        assert!(seen >= 8, "the fixtures are read");
    }

    /// A question or plan still waiting in the transcript is raised again after a restart (a deploy while it shows);
    /// one answered, dismissed, or followed by a new prompt isn't, and a subagent's (in its own transcript) isn't.
    #[test]
    fn an_unanswered_question_is_read_from_the_transcript() {
        let dir = std::env::temp_dir().join(format!("fl-unanswered-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.jsonl");
        let ask = json!({"type": "assistant", "timestamp": "2026-12-05T04:14:51.542Z", "message": {"content": [
            {"type": "text", "text": "One question:"},
            {"type": "tool_use", "id": "toolu_q", "name": "AskUserQuestion", "input": {"questions": [
                {"question": "Ship it?", "header": "Release", "multiSelect": false,
                 "options": [{"label": "Ship it", "description": "Merge it."}, {"label": "Not yet", "description": "Wait."}]}]}}]}});
        let before = json!({"type": "user", "timestamp": "2026-12-05T04:14:47.414Z", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "toolu_b", "content": "200"}]}});
        let queued =
            json!({"type": "queue-operation", "operation": "enqueue", "timestamp": "2026-12-05T04:50:23.683Z"});
        let write = |lines: &[&Value]| {
            std::fs::write(&path, lines.iter().map(|l| l.to_string() + "\n").collect::<String>()).unwrap();
        };
        write(&[&before, &ask, &queued]);
        let (event, at) = unanswered(&path, "s").expect("still asking");
        assert_eq!(at.to_string(), "2026-12-05T04:14:51.542Z");
        let mut t = Tracker::default();
        assert!(t.event(&event, at).is_some());
        let p = t.get("s").unwrap().prompt.clone().unwrap();
        assert_eq!(
            (p.id.as_str(), p.kind, p.questions[0].header.as_str()),
            ("toolu_q", PromptKind::Question, "Release")
        );
        assert_eq!(t.watched().get("s").map(String::as_str), Some("toolu_q"), "its result clears it");

        // Answered or dismissed (Esc writes a result too).
        let result = json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "toolu_q", "content": "User has answered", "is_error": false}]}});
        write(&[&before, &ask, &result]);
        assert!(unanswered(&path, "s").is_none());
        // A prompt typed since.
        let typed = json!({"type": "user", "message": {"content": "carry on"}});
        write(&[&ask, &typed]);
        assert!(unanswered(&path, "s").is_none());
        // The agent went on after it (another call's result came back and it answered something else).
        let later = json!({"type": "assistant", "timestamp": "2026-12-05T04:15:00Z", "message": {"content": [{"type": "text", "text": "Done."}]}});
        write(&[&ask, &later]);
        assert!(unanswered(&path, "s").is_none());
        // A plan waiting is raised too; a subagent's call isn't the main agent's.
        let plan = json!({"type": "assistant", "timestamp": "2026-12-05T04:16:00Z", "message": {"content": [
            {"type": "tool_use", "id": "toolu_p", "name": "ExitPlanMode", "input": {"plan": "1. Do it."}}]}});
        write(&[&plan]);
        assert_eq!(unanswered(&path, "s").unwrap().0["tool_name"], "ExitPlanMode");
        let mut side = ask.clone();
        side["isSidechain"] = json!(true);
        write(&[&side]);
        assert!(unanswered(&path, "s").is_none());
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(&dir);
    }
}
