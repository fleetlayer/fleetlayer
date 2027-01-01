//! Rex, in Rex's own terms: its server API called through the public `rex` command line (`rex api call <method>
//! <json>`, `rex events --all --json`, argv only, never a shell). Every method and field used here is in Rex's public
//! docs (https://www.superlogical.com/rex/docs/reference/api) and in what `rex api describe` prints.
//!
//! Rex's model: a server holds sessions, a session holds windows, a window holds blocks, and a terminal is one kind
//! of block. Fleetlayer's session is one agent running in one terminal block. Rex's apps show a session as a heading
//! over its windows, the tabs, so a Rex session is a workspace (as herdr's are) and a window is a tab.

use std::path::{Path, PathBuf};
use std::time::Duration;

use fleetlayer_protocol::ext::{self, Status};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};

/// The creator of Rex's terminal blocks.
pub const TERMINAL: &str = "com.superlogical.terminal";

/// Agent programs this plugin recognises in a terminal, by the program's name (or the `app` it reports with OSC
/// 7501). Anything else in a terminal (a shell, an editor) isn't a session.
const HARNESSES: &[&str] =
    &["claude", "codex", "opencode", "pi", "gemini", "crush", "amp", "cursor-agent", "goose", "aider", "droid"];

/// How to run `rex`: the program, and the server it talks to (`-S`) when it isn't this user's own.
#[derive(Debug, Clone)]
pub struct Rex {
    pub program: String,
    pub server: Option<String>,
}

/// What a call can fail with.
#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    /// The session or block isn't there.
    NotHere(String),
    /// No Rex server is running, and the plugin doesn't start one (`--autostart=false`): the person closed Rex. A normal
    /// state, not a failure (sc-11780).
    NoServer(String),
    /// Anything else, as a sentence.
    Other(String),
}

impl Failure {
    pub fn message(&self) -> &str {
        match self {
            Failure::NotHere(m) | Failure::NoServer(m) | Failure::Other(m) => m,
        }
    }
}

impl Rex {
    fn command(&self) -> tokio::process::Command {
        let mut c = tokio::process::Command::new(&self.program);
        if let Some(s) = &self.server {
            c.args(["-S", s]);
        }
        // Never start a server of its own: the person's server is the one to read, and a missing one is an error.
        c.arg("--autostart=false");
        c.kill_on_drop(true);
        c
    }

    /// `rex api call <method> <params>`, with Rex's error as a sentence.
    pub async fn call(&self, method: &str, params: &Value) -> Result<Value, Failure> {
        let run = self.command().args(["api", "call", method, &params.to_string()]).output();
        let out = match tokio::time::timeout(Duration::from_secs(15), run).await {
            Ok(r) => r.map_err(|e| Failure::Other(spawn_error(&self.program, &e)))?,
            Err(_) => return Err(Failure::Other(format!("rex api call {method} didn't answer within 15 seconds"))),
        };
        if !out.status.success() {
            return Err(classify(&String::from_utf8_lossy(&out.stderr)));
        }
        if out.stdout.iter().all(u8::is_ascii_whitespace) {
            return Ok(json!({}));
        }
        serde_json::from_slice(&out.stdout).map_err(|e| Failure::Other(format!("reading rex api call {method}: {e}")))
    }

    /// A block method (`block.method`), such as a terminal's `process` or `write`.
    pub async fn block(&self, session: &str, block: &str, method: &str, args: Value) -> Result<Value, Failure> {
        self.call("block.method", &json!({"session_id": session, "block_id": block, "method": method, "args": args}))
            .await
    }

    /// Every agent running in a terminal on the server, with its status.
    pub async fn snapshot(&self, claude_sessions: &Path) -> Result<Vec<Agent>, Failure> {
        let list: SessionList = from(self.call("session.list", &json!({})).await?)?;
        let registrations = claude_registrations(claude_sessions).await;
        let mut agents = vec![];
        for s in list.sessions {
            let view: View = match self.call("session.view", &json!({"session_id": s.session_id})).await {
                Ok(v) => from(v)?,
                // A session that closed while it was being read.
                Err(Failure::NotHere(_)) => continue,
                Err(e) => return Err(e),
            };
            let terminals: Vec<(&Window, &ViewBlock)> =
                view.blocks().filter(|(_, b)| b.creator_name == TERMINAL).collect();
            let mut found = vec![];
            for (w, b) in &terminals {
                let Ok(process) = self.block(&s.session_id, &b.block_id, "process", json!({})).await else { continue };
                let process: Process = serde_json::from_value(process).unwrap_or_default();
                let records = match self.block(&s.session_id, &b.block_id, "program_status", json!({})).await {
                    Ok(v) => serde_json::from_value::<StatusRecords>(v).unwrap_or_default().records,
                    Err(_) => vec![],
                };
                let Some(harness) = harness(&process, &records) else { continue };
                let session_id = claude_session(&harness, &process, &registrations);
                let title = match self.block(&s.session_id, &b.block_id, "title", json!({})).await {
                    Ok(v) => agent_title(&serde_json::from_value(v).unwrap_or_default(), &process),
                    Err(_) => None,
                };
                found.push(Agent {
                    session: s.session_id.clone(),
                    session_label: s.label.clone(),
                    window: w.window_id.clone(),
                    window_label: own_window_label(w),
                    title,
                    block: b.block_id.clone(),
                    block_label: b.label.clone(),
                    harness,
                    session_id,
                    cwd: process.foreground.as_ref().and_then(|p| p.cwd.clone()),
                    status: status(&records),
                    tab: None,
                    human_attached: None,
                });
            }
            if found.is_empty() {
                continue;
            }
            let human = match self.call("session.list_clients", &json!({"session_id": s.session_id})).await {
                Ok(v) => Some(human_attached(&v)),
                Err(_) => None,
            };
            let in_session = found.len();
            let in_window: Vec<usize> =
                found.iter().map(|a| found.iter().filter(|o| o.window == a.window).count()).collect();
            for (mut a, n) in found.into_iter().zip(in_window) {
                a.tab = Some(tab_name(&a, n > 1, in_session > 1));
                a.human_attached = human;
                agents.push(a);
            }
        }
        Ok(agents)
    }

    /// A terminal's status now, from the program status records in it.
    pub async fn status_of(&self, session: &str, block: &str) -> Result<Status, Failure> {
        let v = self.block(session, block, "program_status", json!({})).await?;
        Ok(status(&serde_json::from_value::<StatusRecords>(v).unwrap_or_default().records))
    }

    /// The Claude Code session ID of the agent in a terminal, once Claude Code has registered it.
    pub async fn claude_session_of(&self, session: &str, block: &str, claude_sessions: &Path) -> Option<String> {
        let process: Process =
            serde_json::from_value(self.block(session, block, "process", json!({})).await.ok()?).unwrap_or_default();
        claude_session("claude", &process, &claude_registrations(claude_sessions).await)
    }

    /// `rex new <label> --cwd <cwd> --json -- <program> <args...>`: a new session running the agent. Rex starts it
    /// through the user's login shell, so the agent finds what's on the person's PATH. Answers the session and block.
    pub async fn new_session(
        &self,
        label: &str,
        cwd: &str,
        program: &str,
        args: &[String],
        env: &std::collections::BTreeMap<String, String>,
    ) -> Result<(String, String), Failure> {
        let mut c = self.command();
        c.args(new_args(label, cwd, program, args, env));
        let out = match tokio::time::timeout(Duration::from_secs(30), c.output()).await {
            Ok(r) => r.map_err(|e| Failure::Other(spawn_error(&self.program, &e)))?,
            Err(_) => return Err(Failure::Other("rex new didn't answer within 30 seconds".into())),
        };
        if !out.status.success() {
            return Err(classify(&String::from_utf8_lossy(&out.stderr)));
        }
        let created: Created =
            serde_json::from_slice(&out.stdout).map_err(|e| Failure::Other(format!("reading rex new: {e}")))?;
        let block = created
            .initial_windows
            .iter()
            .flat_map(|w| w.block_ids.iter())
            .next()
            .cloned()
            .ok_or_else(|| Failure::Other("rex new named no terminal".into()))?;
        Ok((created.session_id, block))
    }

    /// Type a message into an agent and submit it: a paste (so newlines stay in one message), then Return.
    pub async fn type_message(&self, session: &str, block: &str, text: &str) -> Result<(), Failure> {
        self.call(
            "block.event",
            &json!({"session_id": session, "block_id": block, "event": {"type": "paste", "payload": {"text": text}}}),
        )
        .await?;
        // The agent takes the paste in before the Return, or the Return lands inside the pasted text.
        tokio::time::sleep(Duration::from_millis(150)).await;
        self.block(session, block, "write", json!({"data": "\r"})).await.map(|_| ())
    }

    /// Press keys and type text in a terminal (`SESSION_KEYS`), a short pause between steps as herdr's plugin does, so
    /// an agent takes each in. Every key is checked first: an unknown one types nothing.
    pub async fn keys(&self, session: &str, block: &str, steps: &[ext::KeyStep]) -> Result<(), Failure> {
        let mut writes = vec![];
        for step in steps {
            writes.push(match step {
                ext::KeyStep::Key(k) => {
                    let mut data = String::new();
                    for name in k.split_whitespace() {
                        data.push_str(
                            &fleetlayer_plugin::keys::key_bytes(name)
                                .ok_or_else(|| Failure::Other(format!("unknown key {name:?}")))?,
                        );
                    }
                    (false, data)
                }
                ext::KeyStep::Text(t) => (false, t.clone()),
                ext::KeyStep::Paste(t) => (true, t.clone()),
            });
        }
        for (i, (paste, data)) in writes.into_iter().enumerate() {
            if i > 0 {
                tokio::time::sleep(Duration::from_millis(350)).await;
            }
            if paste {
                let event = json!({"type": "paste", "payload": {"text": data}});
                self.call("block.event", &json!({"session_id": session, "block_id": block, "event": event})).await?;
            } else if !data.is_empty() {
                self.block(session, block, "write", json!({"data": data})).await?;
            }
        }
        Ok(())
    }

    /// A terminal's last `lines` lines (`SESSION_SCREEN`), as plain text or with its styles (`ansi`), read with Rex's
    /// `format`, as `fleetlayer attach` does.
    pub async fn screen(&self, session: &str, block: &str, lines: u64, ansi: bool) -> Result<String, Failure> {
        let v = self.block(session, block, "format", json!({"format": "vt"})).await?;
        let content = v.get("content").and_then(Value::as_str).unwrap_or_default();
        let lines = usize::try_from(lines).unwrap_or(usize::MAX);
        Ok(crate::terminal::scrollback_of(content, lines, ansi).0)
    }

    /// Press Esc in a terminal: an agent stops its turn.
    pub async fn interrupt(&self, session: &str, block: &str) -> Result<(), Failure> {
        self.block(session, block, "write", json!({"data": "\u{1b}"})).await.map(|_| ())
    }

    /// Close the terminal block the agent runs in (and its session, if it was the last block).
    /// Rex keeps a session whose last block closed, so an agent alone in its session closes the session, as closing
    /// a tab would.
    pub async fn close(&self, session: &str, block: &str) -> Result<(), Failure> {
        let blocks = self.call("session.list_blocks", &json!({"session_id": session})).await?;
        let others = blocks
            .get("blocks")
            .and_then(Value::as_array)
            .is_some_and(|bs| bs.iter().any(|b| b.get("block_id").and_then(Value::as_str) != Some(block)));
        if others {
            self.call("block.close", &json!({"session_id": session, "block_id": block})).await.map(|_| ())
        } else {
            self.call("session.destroy", &json!({"session_id": session})).await.map(|_| ())
        }
    }

    /// `rex events --all --json`: every server event, one JSON object per line, for as long as the server runs.
    pub fn events(&self) -> Result<Events, Failure> {
        let mut c = self.command();
        c.args(["events", "--all", "--json"]).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
        let mut child = c.spawn().map_err(|e| Failure::Other(spawn_error(&self.program, &e)))?;
        let stdout = child.stdout.take().ok_or_else(|| Failure::Other("rex events has no output".into()))?;
        Ok(Events { _child: child, lines: BufReader::new(stdout).lines() })
    }
}

/// The window gets the label too: it's the tab in Rex's apps and in the fleet, so the session keeps the name it was
/// opened with whatever title the agent gives its terminal.
/// The session's variables (the account it runs on) go in through `env`, which runs the agent with them set.
pub fn new_args(
    label: &str,
    cwd: &str,
    program: &str,
    args: &[String],
    env: &std::collections::BTreeMap<String, String>,
) -> Vec<String> {
    let mut a: Vec<String> = ["new", label, "--window", label, "--cwd", cwd, "--json", "--"].map(String::from).into();
    if !env.is_empty() {
        a.push("env".into());
        a.extend(env.iter().map(|(k, v)| format!("{k}={v}")));
    }
    a.push(program.into());
    a.extend(args.iter().cloned());
    a
}

fn from<T: serde::de::DeserializeOwned>(v: Value) -> Result<T, Failure> {
    serde_json::from_value(v).map_err(|e| Failure::Other(format!("reading Rex's answer: {e}")))
}

/// Why `rex` couldn't be run, as a sentence: a missing program says how to point the plugin at it.
pub fn spawn_error(rex: &str, e: &std::io::Error) -> String {
    if e.kind() != std::io::ErrorKind::NotFound {
        return format!("running {rex}: {e}");
    }
    let fix = "give the rex plugin `config: { program: <full path to rex> }` in node.yaml";
    if rex.contains('/') {
        format!("there's no rex at {rex}: {fix}")
    } else {
        let path = std::env::var("PATH").unwrap_or_default();
        format!("{rex} isn't on the node's PATH ({path}): {fix}")
    }
}

/// Rex's error (`Error: … (status=404 code=session_not_found)`) as a sentence, sorted into a kind.
pub fn classify(stderr: &str) -> Failure {
    let line = stderr.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("rex failed");
    let message = line.strip_prefix("Error: ").unwrap_or(line).to_string();
    let code = message.rsplit_once("code=").map(|(_, c)| c.trim_end_matches(')').to_string());
    match code.as_deref() {
        Some("session_not_found" | "not_found") => Failure::NotHere(message),
        _ if message.starts_with("no Rex server is running") || message.contains("autostart is disabled") => {
            Failure::NoServer(message)
        }
        _ => Failure::Other(message),
    }
}

// ---------------------------------------------------------------- what Rex answers

#[derive(Debug, Deserialize)]
struct SessionList {
    #[serde(default)]
    sessions: Vec<SessionRef>,
}

#[derive(Debug, Deserialize)]
struct SessionRef {
    session_id: String,
    #[serde(default)]
    label: Option<String>,
}

#[derive(Debug, Deserialize)]
struct View {
    #[serde(default)]
    windows: Vec<Window>,
}

#[derive(Debug, Deserialize)]
struct Window {
    #[serde(default)]
    window_id: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    layers: Vec<Layer>,
}

#[derive(Debug, Deserialize)]
struct Layer {
    #[serde(default)]
    blocks: Vec<ViewBlock>,
}

#[derive(Debug, Deserialize)]
struct ViewBlock {
    block_id: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    creator_name: String,
}

impl View {
    fn blocks(&self) -> impl Iterator<Item = (&Window, &ViewBlock)> {
        self.windows.iter().flat_map(|w| w.layers.iter().flat_map(|l| l.blocks.iter()).map(move |b| (w, b)))
    }
}

/// A window's label when a person or program gave it one. Rex labels a window it made `Window <the end of its ID>`
/// until then, and its apps show the terminal's title in its place.
fn own_window_label(w: &Window) -> Option<String> {
    let l = w.label.as_deref().map(str::trim).filter(|l| !l.is_empty())?;
    (l != format!("Window {}", short_id(&w.window_id))).then(|| l.to_string())
}

/// The last 8 characters of a Rex ID's UUID, as Rex shows it (`428d0277`).
fn short_id(id: &str) -> String {
    let uuid = id.split_once(':').map_or(id, |(_, u)| u);
    uuid[uuid.len().saturating_sub(8)..].to_string()
}

/// A terminal's title and the process that set it (the block's `title` method).
#[derive(Debug, Default, Deserialize)]
pub struct Title {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub owner: Option<TitleOwner>,
}

#[derive(Debug, Default, Deserialize)]
pub struct TitleOwner {
    #[serde(default)]
    pub pid: Option<u32>,
}

/// The title the agent gave its terminal (Claude Code's is its conversation's title), without a leading status glyph
/// (`✳ `, a spinner frame). A title some other process set (the shell, before the agent started) isn't the agent's.
pub fn agent_title(t: &Title, process: &Process) -> Option<String> {
    let agent = process.foreground.as_ref().and_then(|p| p.pid);
    if t.owner.as_ref().and_then(|o| o.pid).is_some_and(|pid| Some(pid) != agent) {
        return None;
    }
    clean_title(&t.title)
}

/// A title as a tab name: trimmed, and without one leading symbol that's followed by a space (status glyphs).
pub fn clean_title(title: &str) -> Option<String> {
    let t = title.trim();
    let mut chars = t.chars();
    let t = match (chars.next(), chars.as_str()) {
        (Some(c), rest) if !c.is_ascii() && !c.is_alphanumeric() && rest.starts_with(' ') => rest.trim(),
        _ => t,
    };
    (!t.is_empty()).then(|| t.to_string())
}

#[derive(Debug, Deserialize)]
struct Created {
    session_id: String,
    #[serde(default)]
    initial_windows: Vec<CreatedWindow>,
}

#[derive(Debug, Deserialize)]
struct CreatedWindow {
    #[serde(default)]
    block_ids: Vec<String>,
}

#[derive(Debug, Default, Clone, Deserialize)]
pub struct Process {
    #[serde(default)]
    pub child: Option<ProcessInfo>,
    #[serde(default)]
    pub foreground: Option<ProcessInfo>,
}

#[derive(Debug, Default, Clone, Deserialize)]
pub struct ProcessInfo {
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub argv0: Option<String>,
    #[serde(default)]
    pub script: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
}

impl ProcessInfo {
    /// The program's name as Rex says to show it: the first of script, argv0 and name, without its folder.
    fn program(&self) -> Option<String> {
        let p = self.script.as_deref().or(self.argv0.as_deref()).or(self.name.as_deref())?;
        Some(Path::new(p).file_name()?.to_string_lossy().into_owned())
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct StatusRecords {
    #[serde(default)]
    pub records: Vec<StatusRecord>,
}

/// One program status record (OSC 7501).
#[derive(Debug, Default, Clone, Deserialize)]
pub struct StatusRecord {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub app: Option<String>,
    #[serde(default)]
    pub effective_app: Option<String>,
}

/// One agent in a Rex terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agent {
    pub session: String,
    pub session_label: Option<String>,
    pub window: String,
    /// The window's label, when it was given one (not Rex's `Window <id>`).
    pub window_label: Option<String>,
    /// The title the agent gave its terminal.
    pub title: Option<String>,
    pub block: String,
    pub block_label: Option<String>,
    pub harness: String,
    /// The harness's own session ID, when it's known (Claude Code's, from its session registry).
    pub session_id: Option<String>,
    pub cwd: Option<String>,
    pub status: Status,
    pub tab: Option<String>,
    pub human_attached: Option<bool>,
}

fn normalise(name: &str) -> String {
    let n = name.to_ascii_lowercase();
    match n.as_str() {
        "claude-code" | "claude code" => "claude".into(),
        _ => n,
    }
}

/// The agent a terminal runs: its foreground program when that's an agent, else the app its status records name.
pub fn harness(process: &Process, records: &[StatusRecord]) -> Option<String> {
    let known = |n: String| HARNESSES.contains(&n.as_str()).then_some(n);
    if let Some(h) = process.foreground.as_ref().and_then(ProcessInfo::program).map(|p| normalise(&p)).and_then(known) {
        return Some(h);
    }
    records
        .iter()
        .find(|r| r.id.as_deref().unwrap_or("").is_empty())
        .and_then(|r| r.effective_app.as_deref().or(r.app.as_deref()))
        .map(normalise)
        .and_then(known)
}

/// A terminal's status from its records: blocked anywhere wins (a person is needed), then the root record's state.
/// `error` is a finished turn that failed, so it reads as `done`; a state Rex adds later reads as unknown.
pub fn status(records: &[StatusRecord]) -> Status {
    if records.iter().any(|r| r.state == "blocked") {
        return Status::Blocked;
    }
    let root = records.iter().find(|r| r.id.as_deref().unwrap_or("").is_empty());
    let state =
        root.map(|r| r.state.as_str()).or_else(|| records.iter().any(|r| r.state == "working").then_some("working"));
    match state {
        Some("idle") => Status::Idle,
        Some("working") => Status::Working,
        Some("done" | "error") => Status::Done,
        _ => Status::Unknown,
    }
}

/// Whether a person has the session open in a Rex app (a Mac, phone or Windows client), not only the command line.
pub fn human_attached(clients: &Value) -> bool {
    clients
        .get("clients")
        .and_then(Value::as_array)
        .is_some_and(|cs| cs.iter().any(|c| c.pointer("/info/kind").and_then(Value::as_str) == Some("app")))
}

/// The session's name in the fleet: its tab as Rex's apps show it. That's the window's label when it has one
/// (`<window>/<block>` when the window runs several agents), else the title the agent gave its terminal, else the
/// Rex session's label (`<session>/<block>` when the session runs several agents). A session or block with no label
/// goes by the short form of its ID.
pub fn tab_name(a: &Agent, several_in_window: bool, several_in_session: bool) -> String {
    let block =
        || a.block_label.clone().filter(|l| !l.is_empty() && l != "shell").unwrap_or_else(|| short_id(&a.block));
    if let Some(w) = &a.window_label {
        return if several_in_window { format!("{w}/{}", block()) } else { w.clone() };
    }
    if let Some(t) = &a.title {
        return t.clone();
    }
    let s = a.session_label.clone().filter(|l| !l.is_empty()).unwrap_or_else(|| short_id(&a.session));
    if several_in_session { format!("{s}/{}", block()) } else { s }
}

// ---------------------------------------------------------------- Claude Code's session registry

/// Claude Code registers every interactive session in `~/.claude/sessions/<pid>.json`, with its process and its
/// session ID. That's how a terminal's Claude Code gets the ID the fleet knows it by.
pub use fleetlayer_plugin::claude::{Registration, registrations as claude_registrations};

pub fn claude_session(harness: &str, process: &Process, regs: &[Registration]) -> Option<String> {
    if harness != "claude" {
        return None;
    }
    let pids: Vec<u32> = [&process.foreground, &process.child].into_iter().flatten().filter_map(|p| p.pid).collect();
    let r = regs.iter().find(|r| pids.contains(&r.pid))?;
    // A session that parked its conversation as a background job shows the job (sc-9354).
    let known = regs.iter().map(|r| r.session_id.as_str());
    Some(fleetlayer_plugin::claude::shown_session(&r.session_id, r.parked_job_id.as_deref(), known).to_string())
}

/// Claude Code's directory: `CLAUDE_CONFIG_DIR`, else `~/.claude`.
pub fn claude_dir(home: &Path) -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).unwrap_or_else(|| home.join(".claude"))
}

/// A configured path with a leading `~` (`~` or `~/…`) as a path in the person's home; any other path as it is.
pub fn expand_home(home: &Path, p: PathBuf) -> PathBuf {
    match p.strip_prefix("~") {
        Ok(rest) => home.join(rest),
        Err(_) => p,
    }
}

// ---------------------------------------------------------------- events

/// One server event, in the plugin's terms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A terminal's program status changed.
    Status {
        session: String,
        block: String,
    },
    /// The program in a terminal changed: an agent may have started or exited.
    Process {
        session: String,
        block: String,
    },
    /// A program in a terminal set its title: the tab's name when its window has no label of its own.
    Title {
        session: String,
        block: String,
        title: String,
    },
    BlockClosed {
        session: String,
        block: String,
    },
    SessionDestroyed {
        session: String,
    },
    /// Something `snapshot` reads differently now (a new session, a new layout, a new label).
    Changed,
    Other,
}

pub fn parse_event(line: &str) -> Event {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return Event::Other };
    let kind = v.get("type").and_then(Value::as_str).unwrap_or_default();
    let p = v.get("payload").cloned().unwrap_or(Value::Null);
    let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    match kind {
        "session_created" => Event::Changed,
        "session_destroyed" => match s(&p, "session_id") {
            Some(session) => Event::SessionDestroyed { session },
            None => Event::Changed,
        },
        "session_event" => {
            let Some(session) = s(&p, "session_id") else { return Event::Other };
            let e = p.get("event").cloned().unwrap_or(Value::Null);
            let ep = e.get("payload").cloned().unwrap_or(Value::Null);
            match e.get("type").and_then(Value::as_str).unwrap_or_default() {
                "block_event" => {
                    let Some(block) = s(&ep, "block_id") else { return Event::Other };
                    match ep.get("name").and_then(Value::as_str) {
                        Some("program_status_changed") => Event::Status { session, block },
                        Some("process_changed") => Event::Process { session, block },
                        Some("title_changed") => Event::Title {
                            session,
                            block,
                            title: ep.pointer("/payload/title").and_then(Value::as_str).unwrap_or_default().to_string(),
                        },
                        _ => Event::Other,
                    }
                }
                "block_closed" => match s(&ep, "block_id") {
                    Some(block) => Event::BlockClosed { session, block },
                    None => Event::Changed,
                },
                "session_view_changed" | "session_label_changed" | "block_label_changed" => Event::Changed,
                t if t.ends_with("_label_changed") || t.ends_with("_renamed") => Event::Changed,
                _ => Event::Other,
            }
        }
        _ => Event::Other,
    }
}

/// A running `rex events` stream.
pub struct Events {
    _child: tokio::process::Child,
    lines: tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
}

impl Events {
    /// The next event; None when the stream ended (the server stopped or restarted).
    pub async fn next(&mut self) -> std::io::Result<Option<Event>> {
        Ok(self.lines.next_line().await?.map(|l| parse_event(&l)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(id: Option<&str>, state: &str, app: Option<&str>) -> StatusRecord {
        StatusRecord {
            id: id.map(str::to_string),
            state: state.into(),
            app: app.map(str::to_string),
            effective_app: app.map(str::to_string),
        }
    }

    fn fg(name: &str, pid: u32) -> Process {
        Process {
            child: None,
            foreground: Some(ProcessInfo { pid: Some(pid), name: Some(name.into()), ..Default::default() }),
        }
    }

    /// A stand-in `rex` that writes each `api call`'s method and parameters to a log, and answers `format` with a screen.
    fn fake_rex(dir: &Path) -> (Rex, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let log = dir.join("calls");
        let script = dir.join("rex");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s %s\\n' \"$4\" \"$5\" >> {}\ncase \"$5\" in *'\"format\"'*) \
                 printf '%s' '{{\"content\":\"one\\r\\ntwo\\r\\n\\u001b[1mthree\\u001b[0m\\r\\n\\r\\n\"}}' ;; esac\n",
                log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        (Rex { program: script.display().to_string(), server: None }, log)
    }

    /// sc-12951: the node types a message into a Rex terminal itself (`keys`), having read its input box
    /// (`screen`), so the plugin presses each key as its bytes, pastes a paste, and reads the screen's last lines.
    #[tokio::test]
    async fn keys_become_writes_and_pastes_and_the_screen_reads_its_last_lines() {
        let dir = tempfile::tempdir().unwrap();
        let (rex, log) = fake_rex(dir.path());
        let steps = [
            ext::KeyStep::Key("ctrl+u".into()),
            ext::KeyStep::Paste("hi\nthere".into()),
            ext::KeyStep::Key("enter".into()),
        ];
        rex.keys("s1", "b1", &steps).await.unwrap();
        let calls = std::fs::read_to_string(&log).unwrap();
        let calls: Vec<Value> = calls
            .lines()
            .map(|l| {
                let (method, params) = l.split_once(' ').unwrap();
                json!({"method": method, "params": serde_json::from_str::<Value>(params).unwrap()})
            })
            .collect();
        assert_eq!(calls.len(), 3, "{calls:?}");
        assert_eq!(calls[0]["method"], "block.method");
        assert_eq!(calls[0]["params"]["args"]["data"], "\u{15}");
        assert_eq!(calls[1]["method"], "block.event");
        assert_eq!(calls[1]["params"]["event"]["payload"]["text"], "hi\nthere");
        assert_eq!(calls[2]["params"]["args"]["data"], "\r");
        // An unknown key types nothing at all.
        std::fs::remove_file(&log).unwrap();
        assert!(
            rex.keys("s1", "b1", &[ext::KeyStep::Text("x".into()), ext::KeyStep::Key("hyper+q".into())]).await.is_err()
        );
        assert!(!log.exists(), "nothing typed");
        assert_eq!(rex.screen("s1", "b1", 2, false).await.unwrap(), "two\nthree");
        assert_eq!(rex.screen("s1", "b1", 1, true).await.unwrap(), "\u{1b}[1mthree\u{1b}[0m");
    }

    #[test]
    fn a_missing_rex_says_how_to_point_at_it() {
        let gone = std::io::Error::from(std::io::ErrorKind::NotFound);
        assert!(
            spawn_error("rex", &gone)
                .ends_with("give the rex plugin `config: { program: <full path to rex> }` in node.yaml")
        );
        assert!(spawn_error("/opt/rex", &gone).starts_with("there's no rex at /opt/rex: "));
    }

    // As rex 0.1.0-preview.25 printed them (27 November 2026).
    #[test]
    fn rex_errors_read_as_sentences_and_sort_into_kinds() {
        let missing =
            "Error: stream response \"control-2\" failed: session not found (status=404 code=session_not_found)\n";
        assert!(matches!(classify(missing), Failure::NotHere(m) if m.starts_with("stream response")));
        let method =
            "Error: stream response \"control-2\" failed: method not found: \"x\" (status=404 code=method_not_found)";
        assert!(matches!(classify(method), Failure::Other(_)));
        assert_eq!(classify(""), Failure::Other("rex failed".into()));
        // Rex closed by its person, with autostart off (sc-11780): not a failure.
        let closed = "Error: no Rex server is running at /Users/x/Library/Application Support/rex/server.sock, and \
                      autostart is disabled\n";
        assert!(matches!(classify(closed), Failure::NoServer(m) if m.ends_with("autostart is disabled")));
        let refused = "Error: connecting to /Users/x/Library/Application Support/rex/server.sock: Connection refused";
        assert!(matches!(classify(refused), Failure::Other(_)), "a server that's there but won't answer still fails");
    }

    #[test]
    fn status_comes_from_the_program_status_records() {
        assert_eq!(status(&[]), Status::Unknown);
        assert_eq!(status(&[rec(None, "idle", Some("claude"))]), Status::Idle);
        assert_eq!(status(&[rec(Some(""), "working", None)]), Status::Working);
        assert_eq!(status(&[rec(None, "done", None)]), Status::Done);
        assert_eq!(status(&[rec(None, "error", None)]), Status::Done, "a failed turn is finished, waiting");
        assert_eq!(
            status(&[rec(None, "idle", None), rec(Some("build/test"), "blocked", None)]),
            Status::Blocked,
            "a blocked child needs a person even when the root is idle"
        );
        assert_eq!(status(&[rec(Some("worker"), "working", None)]), Status::Working);
        assert_eq!(status(&[rec(None, "napping", None)]), Status::Unknown);
    }

    #[test]
    fn an_agent_is_its_foreground_program_or_the_app_it_reports() {
        assert_eq!(harness(&fg("claude", 1), &[]).as_deref(), Some("claude"));
        assert_eq!(harness(&fg("zsh", 1), &[]), None, "a shell isn't a session");
        assert_eq!(harness(&fg("node", 1), &[rec(None, "idle", Some("claude"))]).as_deref(), Some("claude"));
        assert_eq!(harness(&fg("node", 1), &[rec(None, "idle", Some("terraform"))]), None);
        let wrapped = Process {
            child: None,
            foreground: Some(ProcessInfo {
                argv0: Some("/usr/local/bin/codex".into()),
                name: Some("node".into()),
                ..Default::default()
            }),
        };
        assert_eq!(harness(&wrapped, &[]).as_deref(), Some("codex"));
    }

    #[test]
    fn claude_code_sessions_are_found_by_their_process() {
        let reg = |pid, id: &str, parked: Option<&str>| Registration {
            pid,
            session_id: id.into(),
            parked_job_id: parked.map(Into::into),
            entrypoint: None,
        };
        let regs = vec![reg(7, "s7", None), reg(9, "s9", None)];
        assert_eq!(claude_session("claude", &fg("claude", 9), &regs).as_deref(), Some("s9"));
        assert_eq!(claude_session("claude", &fg("claude", 8), &regs), None);
        assert_eq!(claude_session("codex", &fg("codex", 9), &regs), None);
        // A session that parked its conversation as a background job shows the job (sc-9354).
        let regs = vec![reg(9, "34c5e6a0-67a6", Some("c1013b23")), reg(11, "c1013b23-e1d4", None)];
        assert_eq!(claude_session("claude", &fg("claude", 9), &regs).as_deref(), Some("c1013b23-e1d4"));
    }

    fn agent(session_label: Option<&str>, window_label: Option<&str>, title: Option<&str>, block_label: &str) -> Agent {
        Agent {
            session: "session:01a21c29-0516-7e54-9d15-1e73428d0277".into(),
            session_label: session_label.map(Into::into),
            window: "window:w".into(),
            window_label: window_label.map(Into::into),
            title: title.map(Into::into),
            block: "block:01a21c29-0518-7e1b-a413-6df5eceef2f0".into(),
            block_label: Some(block_label.into()),
            harness: "claude".into(),
            session_id: None,
            cwd: None,
            status: Status::Unknown,
            tab: None,
            human_attached: None,
        }
    }

    #[test]
    fn tab_names_follow_what_rex_shows() {
        // A session the person opened: the heading is the session, the tab the title Claude Code set.
        let a = agent(Some("Onboarding"), None, Some("Rex terminal migration"), "shell");
        assert_eq!(tab_name(&a, false, false), "Rex terminal migration");
        // A window with a label of its own wins over the title (a session Fleetlayer opened, or one renamed).
        let a = agent(Some("work"), Some("esign cert"), Some("Signing certificates"), "shell");
        assert_eq!(tab_name(&a, false, false), "esign cert");
        assert_eq!(tab_name(&agent(Some("w"), Some("esign"), None, "review"), true, true), "esign/review");
        // No window label and no title: the session's label, as before.
        assert_eq!(tab_name(&agent(Some("planning"), None, None, "shell"), false, false), "planning");
        assert_eq!(tab_name(&agent(None, None, None, "shell"), false, false), "428d0277", "no label: the short ID");
        assert_eq!(tab_name(&agent(Some("planning"), None, None, "review"), false, true), "planning/review");
        assert_eq!(tab_name(&agent(Some("planning"), None, None, "shell"), false, true), "planning/eceef2f0");
    }

    #[test]
    fn a_window_rex_named_itself_has_no_label() {
        let w = |label: &str| Window {
            window_id: "window:01a23e10-e82a-74e9-987d-3b3e27d4e94d".into(),
            label: Some(label.into()),
            layers: vec![],
        };
        assert_eq!(own_window_label(&w("Window 27d4e94d")), None, "Rex's own name for it");
        assert_eq!(own_window_label(&w("")), None);
        assert_eq!(own_window_label(&w("deploys")).as_deref(), Some("deploys"));
    }

    #[test]
    fn the_title_is_the_agents_own() {
        let fg = |pid| Process { foreground: Some(ProcessInfo { pid: Some(pid), ..Default::default() }), child: None };
        let t = |title: &str, owner: Option<u32>| Title {
            title: title.into(),
            owner: owner.map(|pid| TitleOwner { pid: Some(pid) }),
        };
        assert_eq!(
            agent_title(&t("Rex terminal migration", Some(51567)), &fg(51567)).as_deref(),
            Some("Rex terminal migration")
        );
        assert_eq!(agent_title(&t("✳ planning", Some(7)), &fg(7)).as_deref(), Some("planning"), "no status glyph");
        assert_eq!(agent_title(&t("⠂ planning", None), &fg(7)).as_deref(), Some("planning"), "owner unknown: taken");
        assert_eq!(agent_title(&t("nathan@mac: ~", Some(6)), &fg(7)), None, "the shell's title isn't the agent's");
        assert_eq!(agent_title(&t("  ", Some(7)), &fg(7)), None);
        assert_eq!(clean_title("~/code").as_deref(), Some("~/code"), "only a glyph followed by a space goes");
    }

    #[test]
    fn a_person_is_attached_when_an_app_is() {
        assert!(human_attached(
            &json!({"clients": [{"info": {"kind": "cli"}}, {"info": {"kind": "app", "platform": "ios"}}]})
        ));
        assert!(!human_attached(&json!({"clients": [{"info": {"kind": "cli"}}]})));
        assert!(!human_attached(&json!({"clients": null})));
    }

    #[test]
    fn a_sessions_variables_go_in_through_env() {
        let env = [("CLAUDE_SECURESTORAGE_CONFIG_DIR".to_string(), String::new())].into();
        let a = new_args("t", "/w", "claude", &[], &env);
        assert_eq!(&a[8..], ["env", "CLAUDE_SECURESTORAGE_CONFIG_DIR=", "claude"]);
    }

    #[test]
    fn new_sessions_run_the_agent_after_the_separator() {
        assert_eq!(
            new_args("esign cert", "/w", "claude", &["--name".into(), "esign cert".into()], &Default::default()),
            [
                "new",
                "esign cert",
                "--window",
                "esign cert",
                "--cwd",
                "/w",
                "--json",
                "--",
                "claude",
                "--name",
                "esign cert"
            ]
        );
    }

    // Lines as `rex events --all --json` printed them (rex 0.1.0-preview.25, 27 November 2026), shortened.
    #[test]
    fn rex_events_parse() {
        let status = r#"{"type":"session_event","payload":{"session_id":"session:a","event":{"type":"block_event","payload":{"block_id":"block:b","creator_name":"com.superlogical.terminal","name":"program_status_changed","payload":{"id":"","record":{"state":"idle","app":"claude","effective_app":"claude","updated_at":"2026-11-27T21:40:09.585211965+13:00","owner":{"pid":411469,"name":"dash"}},"reason":"report"}}}}}"#;
        assert_eq!(parse_event(status), Event::Status { session: "session:a".into(), block: "block:b".into() });
        let process = r#"{"type":"session_event","payload":{"session_id":"session:a","event":{"type":"block_event","payload":{"block_id":"block:b","creator_name":"com.superlogical.terminal","name":"process_changed","payload":{"generation":2,"foreground":{"pid":413174,"user_id":1001,"user":"nathan","name":"dash","path":"/usr/bin/dash","argv0":"/bin/sh","cwd":"/tmp"}}}}}}"#;
        assert_eq!(parse_event(process), Event::Process { session: "session:a".into(), block: "block:b".into() });
        // As rex 1.0.1's API describes title_changed (4 December 2026).
        let title = r#"{"type":"session_event","payload":{"session_id":"session:a","event":{"type":"block_event","payload":{"block_id":"block:b","creator_name":"com.superlogical.terminal","name":"title_changed","payload":{"title":"Rex terminal migration","owner":{"pid":51567,"name":"2.1.336"}}}}}}"#;
        assert_eq!(
            parse_event(title),
            Event::Title {
                session: "session:a".into(),
                block: "block:b".into(),
                title: "Rex terminal migration".into()
            }
        );
        let closed = r#"{"type":"session_event","payload":{"session_id":"session:a","event":{"type":"block_closed","payload":{"block_id":"block:b"}}}}"#;
        assert_eq!(parse_event(closed), Event::BlockClosed { session: "session:a".into(), block: "block:b".into() });
        let gone = r#"{"type":"session_destroyed","payload":{"session_id":"session:a"}}"#;
        assert_eq!(parse_event(gone), Event::SessionDestroyed { session: "session:a".into() });
        let created = r#"{"type":"session_created","payload":{"session":{"session_id":"session:c","label":"second"}}}"#;
        assert_eq!(parse_event(created), Event::Changed);
        let view = r#"{"type":"session_event","payload":{"session_id":"session:a","event":{"type":"session_view_changed","payload":{"revision":2}}}}"#;
        assert_eq!(parse_event(view), Event::Changed);
        let joined = r#"{"type":"client_joined","payload":{"client":{"client_id":"client:x"}}}"#;
        assert_eq!(parse_event(joined), Event::Other);
        assert_eq!(parse_event("not json"), Event::Other);
    }

    #[test]
    fn a_claude_dir_with_a_tilde_is_in_the_home() {
        let home = Path::new("/home/ada");
        assert_eq!(expand_home(home, "~/.claude".into()), PathBuf::from("/home/ada/.claude"));
        assert_eq!(expand_home(home, "~".into()), PathBuf::from("/home/ada"));
        assert_eq!(expand_home(home, "/srv/claude".into()), PathBuf::from("/srv/claude"));
        assert_eq!(
            expand_home(home, "~bob/.claude".into()),
            PathBuf::from("~bob/.claude"),
            "another user's home isn't guessed"
        );
    }
}
