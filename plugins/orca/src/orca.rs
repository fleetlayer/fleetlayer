//! Talking to Orca: its runtime's local socket, and what its answers mean in the fleet's terms.
//!
//! Orca's CLI finds the running Orca (the desktop app or `orca serve`) through `<userData>/orca-runtime.json`, which
//! names a Unix socket and a token, and speaks newline-delimited JSON over it: `{id, authToken, method, params}` in,
//! `{id, ok, result | error}` out, one answer per request. This module speaks the same thing directly, so a status
//! read costs no Node.js start-up, and the CLI's name (`orca`, `orca-ide` on Linux) doesn't matter.
//!
//! The method names and fields come from Orca's source (github.com/stablyai/orca, MIT, read at v1.4.214):
//! `src/shared/remote-runtime/bootstrap/runtime-bootstrap.ts`, `src/cli/runtime/connection/transport.ts`,
//! `src/shared/rpc-contract/`, `src/shared/worktree/catalog/runtime-worktree-contracts.ts` and
//! `src/shared/terminal/runtime/`. No code is copied from it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use fleetlayer_protocol::ext::Status;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// How long one call may take. Orca answers list and send calls in milliseconds; a wait passes its own timeout.
const CALL_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// Orca isn't running for this user (no runtime file, or nothing listening on its socket).
    NotRunning(String),
    /// The terminal or session asked about isn't there any more.
    NotHere(String),
    /// Text went into the agent's input box but wasn't submitted: it may yet be, so it mustn't be sent again.
    Pasted(String),
    Other(String),
}

impl Failure {
    pub fn message(&self) -> &str {
        match self {
            Failure::NotRunning(m) | Failure::NotHere(m) | Failure::Pasted(m) | Failure::Other(m) => m,
        }
    }
}

/// Orca's profile folder: `$ORCA_USER_DATA_PATH`, else where Orca keeps it on this system (`metadata.ts`).
pub fn user_data(home: &Path) -> PathBuf {
    if let Some(p) = std::env::var_os("ORCA_USER_DATA_PATH").filter(|p| !p.is_empty()) {
        return PathBuf::from(p);
    }
    if cfg!(target_os = "macos") {
        return home.join("Library/Application Support/orca");
    }
    match std::env::var_os("XDG_CONFIG_HOME").filter(|d| !d.is_empty()) {
        Some(d) => PathBuf::from(d).join("orca"),
        None => home.join(".config/orca"),
    }
}

/// `orca-runtime.json`, as much of it as the plugin reads.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RuntimeFile {
    #[serde(default)]
    transports: Vec<Transport>,
    auth_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Transport {
    kind: String,
    endpoint: String,
}

/// A connection to the Orca of one profile.
#[derive(Debug, Clone)]
pub struct Orca {
    pub user_data: PathBuf,
}

impl Orca {
    /// The runtime's socket and token, read afresh each call: Orca writes a new file when it restarts.
    async fn runtime(&self) -> Result<(PathBuf, String), Failure> {
        let file = self.user_data.join("orca-runtime.json");
        let bytes = tokio::fs::read(&file).await.map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                Failure::NotRunning(format!("Orca isn't running ({} is missing)", file.display()))
            }
            _ => Failure::Other(format!("can't read {}: {e}", file.display())),
        })?;
        let rt: RuntimeFile = serde_json::from_slice(&bytes)
            .map_err(|e| Failure::Other(format!("{} isn't what this plugin expects: {e}", file.display())))?;
        let socket = rt
            .transports
            .iter()
            .find(|t| t.kind == "unix")
            .map(|t| PathBuf::from(&t.endpoint))
            .ok_or_else(|| Failure::Other(format!("{} names no Unix socket", file.display())))?;
        let token = rt
            .auth_token
            .filter(|t| !t.is_empty())
            .ok_or_else(|| Failure::Other(format!("{} has no token", file.display())))?;
        Ok((socket, token))
    }

    /// Call one method and return its `result`.
    pub async fn call(&self, method: &str, params: Value) -> Result<Value, Failure> {
        self.call_within(method, params, CALL_TIMEOUT).await
    }

    pub async fn call_within(&self, method: &str, params: Value, within: Duration) -> Result<Value, Failure> {
        self.request(method, params, None, within).await
    }

    /// Call one method with an `orchestrationRequestId` beside its params: Orca keys a change by it, so one sent
    /// twice happens once.
    pub async fn call_keyed(&self, method: &str, params: Value, request_id: &str) -> Result<Value, Failure> {
        self.request(method, params, Some(request_id), CALL_TIMEOUT).await
    }

    async fn request(
        &self,
        method: &str,
        params: Value,
        request_id: Option<&str>,
        within: Duration,
    ) -> Result<Value, Failure> {
        let (socket, token) = self.runtime().await?;
        let id = format!("fleetlayer-{}", next_id());
        let mut request = json!({"id": id, "authToken": token, "method": method, "params": params});
        if let Some(key) = request_id {
            request["orchestrationRequestId"] = json!(key);
        }
        let run = async {
            let stream = tokio::net::UnixStream::connect(&socket).await.map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused => {
                    Failure::NotRunning(format!("Orca isn't running (nothing listens on {})", socket.display()))
                }
                _ => Failure::Other(format!("can't reach Orca at {}: {e}", socket.display())),
            })?;
            let (read, mut write) = stream.into_split();
            let mut line = serde_json::to_vec(&request).map_err(|e| Failure::Other(e.to_string()))?;
            line.push(b'\n');
            write.write_all(&line).await.map_err(|e| Failure::Other(format!("writing to Orca: {e}")))?;
            let mut lines = BufReader::new(read).lines();
            loop {
                let Some(l) = lines.next_line().await.map_err(|e| Failure::Other(format!("reading from Orca: {e}")))?
                else {
                    return Err(Failure::Other(format!("Orca closed the connection before answering {method}")));
                };
                let v: Value = serde_json::from_str(&l)
                    .map_err(|e| Failure::Other(format!("Orca's answer to {method} isn't JSON: {e}")))?;
                // Long calls send keepalives every 10 seconds; anything not ours is skipped too.
                if v.get("_keepalive").is_some() || v.get("id").and_then(Value::as_str) != Some(id.as_str()) {
                    continue;
                }
                return answer(method, v);
            }
        };
        tokio::time::timeout(within, run)
            .await
            .map_err(|_| Failure::Other(format!("Orca didn't answer {method} within {} s", within.as_secs())))?
    }
}

fn next_id() -> u64 {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// An answer envelope's result, or its error sorted into a kind.
pub fn answer(method: &str, v: Value) -> Result<Value, Failure> {
    if v.get("ok").and_then(Value::as_bool) == Some(true) {
        return Ok(v.get("result").cloned().unwrap_or(Value::Null));
    }
    let code = v.pointer("/error/code").and_then(Value::as_str).unwrap_or("");
    let message = v.pointer("/error/message").and_then(Value::as_str).unwrap_or("no reason given");
    Err(match code {
        "terminal_gone" | "terminal_handle_stale" | "terminal_not_found" | "not_found" => {
            Failure::NotHere(format!("Orca says: {message}"))
        }
        "unauthorized" => Failure::Other(format!(
            "Orca refused this plugin's token for {method} (is another Orca using this profile?): {message}"
        )),
        _ => Failure::Other(format!(
            "Orca refused {method}: {message}{}",
            if code.is_empty() { String::new() } else { format!(" ({code})") }
        )),
    })
}

// ---------------------------------------------------------------- listing

/// A worktree row from `worktree.ps`, as much as the plugin reads.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Worktree {
    pub worktree_id: String,
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub agents: Vec<AgentRow>,
}

/// An agent row (`RuntimeWorktreeAgentRow`): where Orca keeps an agent's status.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentRow {
    pub pane_key: String,
    /// Its terminal handle (`term_…`), or a chat's address. Old Orcas leave it out.
    #[serde(default)]
    pub address: Option<String>,
    pub state: String,
    #[serde(default)]
    pub agent_type: Option<String>,
    #[serde(default)]
    pub state_started_at: Option<f64>,
    /// A chat's conversation, which keeps its ID through `/clear`: chats only.
    #[serde(default)]
    pub orca_session_id: Option<String>,
    /// A chat's title, as Orca shows it.
    #[serde(default)]
    pub conversation_name: Option<String>,
}

/// Where a chat's rows point: `orca_session_id:<the chat's session>`.
pub const CHAT: &str = "orca_session_id:";

/// A terminal from `terminal.list` (`RuntimeTerminalSummary`).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Terminal {
    pub handle: String,
    #[serde(default)]
    pub worktree_path: String,
    #[serde(default)]
    pub tab_id: String,
    #[serde(default)]
    pub leaf_id: String,
    #[serde(default)]
    pub title: Option<String>,
    /// A person's name for this pane.
    #[serde(default)]
    pub pane_title: Option<String>,
    #[serde(default)]
    pub connected: bool,
    #[serde(default)]
    pub agent_identity: Option<String>,
    #[serde(default)]
    pub execution_host_id: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostScope {
    #[serde(default)]
    pub omitted_host_ids: Vec<String>,
}

/// One agent in Orca, in a terminal or in Orca's chat panel, in the plugin's terms.
#[derive(Debug, Clone, PartialEq)]
pub struct Agent {
    /// The session's address: its terminal handle, or `orca_session_id:<conversation>` for a chat.
    pub handle: String,
    /// A chat's own session (Orca's, not the harness's), which `/clear` replaces. None for a terminal.
    pub chat: Option<String>,
    pub pane_key: String,
    /// The worktree's name as Orca's sidebar shows it.
    pub worktree: String,
    pub repo: String,
    pub cwd: String,
    /// What the session goes by in the fleet (`tab_name`).
    pub tab: String,
    pub harness: String,
    pub status: Status,
    /// When Orca saw it take on its state (milliseconds since the epoch).
    pub status_since_ms: Option<i64>,
    /// Claude Code's own session ID, when it's Claude Code and its registration was found.
    pub session_id: Option<String>,
    /// Where it runs: `local`, or `ssh:<host>` for an SSH target Orca drives.
    pub host: Option<String>,
}

/// Orca's agent state, in the fleet's words. Orca's `waiting` is its "needs you" (a question the agent asked), like
/// `blocked` (a permission prompt); `done` is a finished turn.
pub fn status(state: &str) -> Status {
    match state {
        "working" => Status::Working,
        "blocked" | "waiting" => Status::Blocked,
        "done" => Status::Done,
        _ => Status::Unknown,
    }
}

/// The harness name Fleetlayer uses for Orca's agent type.
pub fn harness(agent_type: Option<&str>, identity: Option<&str>) -> Option<String> {
    let t = agent_type.filter(|t| !t.is_empty() && *t != "unknown").or(identity.filter(|t| !t.is_empty()))?;
    Some(match t {
        "claude-code" => "claude".into(),
        other => other.to_string(),
    })
}

/// What the session is called. A pane the person named goes by that name. Otherwise it's the worktree's name, as
/// Orca's sidebar leads with it; with several agents in one worktree, `<worktree>/<pane>`, after the terminal's title
/// when it has one of its own (Claude Code's is its conversation's title) or its handle's first characters.
pub fn tab_name(worktree: &str, t: &Terminal, several: bool) -> String {
    if let Some(name) = t.pane_title.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        return name.to_string();
    }
    let base = if worktree.trim().is_empty() { short(&t.handle) } else { worktree.trim().to_string() };
    if !several {
        return base;
    }
    let pane = t.title.as_deref().and_then(clean_title).unwrap_or_else(|| short(&t.handle));
    format!("{base}/{pane}")
}

/// A terminal title without the status glyph agents put in front of it (Claude Code's spinner and `✳`).
pub fn clean_title(title: &str) -> Option<String> {
    let t = title.trim_start_matches(|c: char| !c.is_alphanumeric() && !c.is_ascii_punctuation() || c.is_whitespace());
    let t = t.trim();
    (!t.is_empty()).then(|| t.to_string())
}

/// What a chat is called: its worktree's name, as for a terminal; with several agents in the worktree,
/// `<worktree>/<the chat's title>`, or its conversation's first characters before it has one.
pub fn chat_name(worktree: &str, title: Option<&str>, conversation: &str, several: bool) -> String {
    let id: String = conversation.chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect();
    let base = if worktree.trim().is_empty() { format!("chat-{id}") } else { worktree.trim().to_string() };
    if !several {
        return base;
    }
    let chat = title.and_then(clean_title).unwrap_or_else(|| format!("chat-{id}"));
    format!("{base}/{chat}")
}

fn short(handle: &str) -> String {
    let id = handle.strip_prefix("term_").unwrap_or(handle);
    let id: String = id.chars().filter(|c| *c != '-').take(8).collect();
    format!("term-{id}")
}

/// The agents in Orca's answers: each agent row with a live terminal, joined with that terminal.
pub fn agents(worktrees: &[Worktree], terminals: &[Terminal]) -> Vec<Agent> {
    let by_handle: HashMap<&str, &Terminal> = terminals.iter().map(|t| (t.handle.as_str(), t)).collect();
    let by_pane: HashMap<String, &Terminal> =
        terminals.iter().map(|t| (format!("{}:{}", t.tab_id, t.leaf_id), t)).collect();
    let mut out = vec![];
    for w in worktrees {
        let rows: Vec<(&AgentRow, &Terminal)> = w
            .agents
            .iter()
            .filter_map(|a| {
                // A row's address is its handle; a re-minted handle is found again by the pane.
                let t = a.address.as_deref().and_then(|h| by_handle.get(h)).or_else(|| by_pane.get(&a.pane_key))?;
                t.connected.then_some((a, *t))
            })
            .collect();
        let chats: Vec<&AgentRow> =
            w.agents.iter().filter(|a| a.address.as_deref().is_some_and(|h| h.starts_with(CHAT))).collect();
        let several = rows.len() + chats.len() > 1;
        let worktree = if w.display_name.is_empty() { &w.branch } else { &w.display_name };
        for a in chats {
            let Some(harness) = harness(a.agent_type.as_deref(), None) else { continue };
            let session = a.address.as_deref().unwrap_or_default().trim_start_matches(CHAT).to_string();
            let conversation = a.orca_session_id.clone().filter(|c| !c.is_empty()).unwrap_or_else(|| session.clone());
            out.push(Agent {
                handle: format!("{CHAT}{conversation}"),
                chat: Some(session),
                pane_key: a.pane_key.clone(),
                worktree: worktree.clone(),
                repo: w.repo.clone(),
                cwd: w.path.clone(),
                tab: chat_name(worktree, a.conversation_name.as_deref(), &conversation, several),
                harness,
                status: status(&a.state),
                status_since_ms: a.state_started_at.map(|ms| ms as i64),
                session_id: None,
                host: None,
            });
        }
        for (a, t) in rows {
            let Some(harness) = harness(a.agent_type.as_deref(), t.agent_identity.as_deref()) else { continue };
            out.push(Agent {
                handle: t.handle.clone(),
                chat: None,
                pane_key: a.pane_key.clone(),
                worktree: if w.display_name.is_empty() { w.branch.clone() } else { w.display_name.clone() },
                repo: w.repo.clone(),
                cwd: if t.worktree_path.is_empty() { w.path.clone() } else { t.worktree_path.clone() },
                tab: tab_name(if w.display_name.is_empty() { &w.branch } else { &w.display_name }, t, several),
                harness,
                status: status(&a.state),
                status_since_ms: a.state_started_at.map(|ms| ms as i64),
                session_id: None,
                host: t.execution_host_id.clone(),
            });
        }
    }
    out
}

/// The `worktrees` and `hostScope` of a `worktree.ps` answer.
pub fn parse_ps(v: &Value) -> Result<(Vec<Worktree>, HostScope), Failure> {
    let worktrees = serde_json::from_value(v.get("worktrees").cloned().unwrap_or(Value::Array(vec![])))
        .map_err(|e| Failure::Other(format!("Orca's worktree.ps answer isn't what this plugin expects: {e}")))?;
    let scope = v.get("hostScope").cloned().map(serde_json::from_value).transpose().ok().flatten().unwrap_or_default();
    Ok((worktrees, scope))
}

/// The `terminals` of a `terminal.list` answer.
pub fn parse_terminals(v: &Value) -> Result<Vec<Terminal>, Failure> {
    serde_json::from_value(v.get("terminals").cloned().unwrap_or(Value::Array(vec![])))
        .map_err(|e| Failure::Other(format!("Orca's terminal.list answer isn't what this plugin expects: {e}")))
}

/// What one look at Orca found.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub agents: Vec<Agent>,
    /// Hosts whose agents this Orca knows of but doesn't list here (paired Orca servers).
    pub omitted_hosts: Vec<String>,
    /// Whether Orca answered: false when it isn't running.
    pub running: bool,
    /// The handles of every connected terminal, agent or not: an agent gone from a terminal still here exited.
    pub terminals: Vec<String>,
}

impl Orca {
    pub async fn snapshot(&self, claude_sessions: &Path) -> Result<Snapshot, Failure> {
        let ps = self.call("worktree.ps", json!({"limit": 1000})).await?;
        let list = self.call("terminal.list", json!({"limit": 1000})).await?;
        let (worktrees, scope) = parse_ps(&ps)?;
        let terminals = parse_terminals(&list)?;
        let mut agents = agents(&worktrees, &terminals);
        if agents.iter().any(|a| a.harness == "claude") {
            let regs = claude_registrations(claude_sessions).await;
            let known: Vec<String> = regs.iter().map(|r| r.session_id.clone()).collect();
            // Each registered process's place, read once per look.
            let placed: Vec<(Registration, Place)> = tokio::task::spawn_blocking(move || {
                regs.into_iter().filter_map(|r| place_of(r.pid).map(|p| (r, p))).collect()
            })
            .await
            .unwrap_or_default();
            for a in agents.iter_mut().filter(|a| a.harness == "claude") {
                a.session_id = claude_session(a, &placed, &known);
            }
        }
        let terminals = terminals.into_iter().filter(|t| t.connected).map(|t| t.handle).collect();
        Ok(Snapshot { agents, omitted_hosts: scope.omitted_host_ids, running: true, terminals })
    }

    /// Type `text` into a terminal as one prompt and press Return: Orca pastes it (so several lines stay one message)
    /// and holds Return back when a dialog is on the screen, which is reported as a failure.
    pub async fn type_message(&self, handle: &str, text: &str) -> Result<(), Failure> {
        let r = self
            .call("terminal.send", json!({"terminal": handle, "text": text, "enter": true, "agentPrompt": true}))
            .await?;
        sent(&r)
    }

    /// Press Esc, as a person stopping the agent's turn would.
    pub async fn interrupt(&self, handle: &str) -> Result<(), Failure> {
        let r = self.call("terminal.send", json!({"terminal": handle, "text": "\u{1b}"})).await?;
        sent(&r)
    }

    /// The terminal's screen as Orca renders it now, one string per row, and whether its program has exited. Orca's
    /// screen read is plain text: no colours and no cursor.
    pub async fn screen(&self, handle: &str) -> Result<(Vec<String>, bool), Failure> {
        let r = self.call("terminal.read", json!({"terminal": handle, "screen": true})).await?;
        screen_of(&r)
    }

    /// Write `text` into a terminal as it is, control characters included (keys, a paste, raw input): no paste
    /// handling and no Return of Orca's own.
    pub async fn write(&self, handle: &str, text: &str) -> Result<(), Failure> {
        let r = self.call("terminal.send", json!({"terminal": handle, "text": text})).await?;
        sent(&r)
    }

    /// The newest `lines` lines of what the terminal printed, as plain text, and whether there was more before them.
    pub async fn history(&self, handle: &str, lines: u64) -> Result<(String, bool), Failure> {
        let r = self.call("terminal.read", json!({"terminal": handle, "limit": lines})).await?;
        let t = r
            .get("terminal")
            .ok_or_else(|| Failure::Other("Orca's answer to terminal.read had no `terminal`".into()))?;
        let rows = rows_of(t);
        let more = ["truncated", "limited"].iter().any(|k| t.get(*k).and_then(Value::as_bool) == Some(true));
        Ok((rows.join("\n"), more))
    }

    pub async fn close(&self, handle: &str) -> Result<(), Failure> {
        self.call("terminal.close", json!({"terminal": handle})).await.map(|_| ())
    }

    /// Give an agent a message: typed into its terminal, or sent to its chat, where Orca queues it behind a turn
    /// that's running.
    pub async fn message(&self, a: &Agent, text: &str) -> Result<(), Failure> {
        if a.chat.is_none() {
            return self.type_message(&a.handle, text).await;
        }
        let r = self.call_keyed("agent.send", json!({"id": a.handle, "text": text}), &uuid()).await?;
        chat_sent(&r)
    }

    /// Stop an agent's turn: Esc in a terminal, Orca's Stop in a chat.
    pub async fn stop(&self, a: &Agent) -> Result<(), Failure> {
        let Some(chat) = &a.chat else { return self.interrupt(&a.handle).await };
        let r = self.call("agentSession.cancel", json!({"envelope": cancel_envelope(chat, now_ms())})).await?;
        if r.get("ok").and_then(Value::as_bool) == Some(false) {
            return Err(Failure::Other(format!("Orca didn't stop the chat's turn: {}", r["refusal"])));
        }
        Ok(())
    }

    /// Close an agent's terminal, or its chat (Orca keeps the conversation, which the person can open again).
    pub async fn close_agent(&self, a: &Agent) -> Result<(), Failure> {
        match &a.chat {
            None => self.close(&a.handle).await,
            Some(chat) => self.call("agentSession.close", json!({"sessionId": chat})).await.map(|_| ()),
        }
    }

    /// Open a terminal in the Orca worktree that holds `cwd`, in the background (it doesn't take the person's focus),
    /// running `program` with `args` and `env`. The tab and pane are named `label`; naming the pane needs the desktop
    /// app (`orca serve` can't), so a pane that keeps its own title isn't a failure. Returns the terminal's handle.
    pub async fn open(
        &self,
        label: &str,
        cwd: &str,
        program: &str,
        args: &[String],
        env: &std::collections::BTreeMap<String, String>,
    ) -> Result<String, Failure> {
        let worktree_id = self.worktree_of(cwd).await?;
        let r = self
            .call(
                "terminal.create",
                json!({
                    "worktree": format!("id:{worktree_id}"),
                    "cwd": cwd,
                    "command": shell_command(program, args),
                    "env": env,
                    "title": label,
                    "presentation": "background",
                }),
            )
            .await?;
        let handle = r
            .pointer("/terminal/handle")
            .and_then(Value::as_str)
            .ok_or_else(|| Failure::Other("Orca opened a terminal but didn't say which".into()))?
            .to_string();
        if let Err(e) = self.call("terminal.setPaneTitle", json!({"terminal": handle, "title": label})).await {
            tracing::debug!("naming {handle}'s pane {label}: {}", e.message());
        }
        Ok(handle)
    }

    /// The ID of the Orca worktree that holds `cwd`.
    async fn worktree_of(&self, cwd: &str) -> Result<String, Failure> {
        let ps = self.call("worktree.ps", json!({"limit": 1000})).await?;
        let (worktrees, _) = parse_ps(&ps)?;
        let w = enclosing(&worktrees, cwd).ok_or_else(|| Failure::Other(not_in_a_worktree(cwd, &worktrees)))?;
        Ok(w.worktree_id.clone())
    }

    /// Open Claude Code as a chat in the Orca worktree that holds `cwd`, in the background, with `options` (a model
    /// and an effort, [`chat_options`]) and a first prompt Orca sends once it's ready. Returns the chat's session ID.
    /// The chat is named `label` in Orca, as a name the person gave it, so Orca's own titles don't replace it; a chat
    /// Orca couldn't name isn't a failure. A host that opens a terminal in its place (chats off there) has that
    /// terminal closed again, and says why.
    pub async fn open_chat(
        &self,
        label: &str,
        cwd: &str,
        prompt: Option<&str>,
        options: &std::collections::BTreeMap<String, String>,
    ) -> Result<String, Failure> {
        let worktree_id = self.worktree_of(cwd).await?;
        let mut p = json!({
            "agent": "claude",
            "target": {"kind": "existing", "worktree": format!("id:{worktree_id}")},
            "cwd": cwd,
            "surface": "chat",
            "presentation": "background",
        });
        if !options.is_empty() {
            p["sessionOptions"] = json!(options);
        }
        if let Some(text) = prompt {
            p["prompt"] = json!({"text": text, "delivery": "submit"});
        }
        let r = self.call_within("agent.launch", p, Duration::from_secs(130)).await?;
        match launched(&r)? {
            Launched::Chat(session) => {
                if let Err(e) = self.call("agentSession.rename", json!({"sessionId": session, "name": label})).await {
                    tracing::debug!("naming chat {session} {label}: {}", e.message());
                }
                Ok(session)
            }
            Launched::Terminal { handle, why } => {
                if let Err(e) = self.close(&handle).await {
                    tracing::warn!("closing the terminal Orca opened in place of a chat: {}", e.message());
                }
                Err(Failure::Other(format!("Orca opened a terminal rather than a chat there: {why}")))
            }
        }
    }

    /// Wait until the agent in `handle` takes input (Orca's `tui-idle`), up to `within`. The reason when it doesn't.
    pub async fn wait_ready(&self, handle: &str, within: Duration) -> Result<(), String> {
        let ms = within.as_millis() as u64;
        let r = self
            .call_within(
                "terminal.wait",
                json!({"terminal": handle, "for": "tui-idle", "timeoutMs": ms}),
                within + Duration::from_secs(10),
            )
            .await
            .map_err(|e| e.message().to_string())?;
        waited(&r, within)
    }
}

/// What `agent.launch` opened.
#[derive(Debug, PartialEq, Eq)]
pub enum Launched {
    /// A chat, by its session ID.
    Chat(String),
    /// A terminal in its place, with Orca's reason.
    Terminal { handle: String, why: String },
}

/// What an `agent.launch` answer (`{"outcome": {...}, "receipt": {...}}`) says it opened.
pub fn launched(r: &Value) -> Result<Launched, Failure> {
    let o = &r["outcome"];
    let s = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_string);
    match (o["kind"].as_str(), s(&o["sessionId"]), s(&o["handle"])) {
        (Some("structured"), Some(session), _) => Ok(Launched::Chat(session)),
        (Some("terminal"), _, Some(handle)) => Ok(Launched::Terminal {
            handle,
            why: s(&r["receipt"]["detail"]).unwrap_or_else(|| "it didn't say why".into()),
        }),
        _ => Err(Failure::Other(format!("Orca's answer to agent.launch named no chat or terminal: {r}"))),
    }
}

/// The session options a chat is opened with, from the arguments the node gives Claude Code: its model and effort.
/// The tab's name (`--name`) and Fleetlayer's MCP server (`--mcp-config`) don't apply to a chat. Anything else (a
/// permission mode above all) a chat can't take: Orca's chat settings decide it, so the start is refused rather than
/// run without it.
pub fn chat_options(args: &[String]) -> Result<std::collections::BTreeMap<String, String>, String> {
    let mut out = std::collections::BTreeMap::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let (flag, inline) = match a.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f, Some(v.to_string())),
            _ => (a.as_str(), None),
        };
        // A flag's value, never the next flag: `--name --dangerously-skip-permissions` mustn't swallow the second.
        let mut value = || match inline.clone().or_else(|| it.next().cloned()) {
            Some(v) if !v.is_empty() && !v.starts_with('-') => Ok(v),
            _ => Err(format!("{flag} has no value of its own, so a chat can't tell what follows it")),
        };
        match flag {
            "--name" | "-n" | "--mcp-config" => {
                value()?;
            }
            "--model" => {
                out.insert("model".to_string(), value()?);
            }
            "--effort" => {
                out.insert("effort".to_string(), value()?);
            }
            _ => {
                return Err(format!(
                    "a chat in Orca takes a model and an effort, not {flag} (from node.yaml's arguments for Claude Code \
                     or the preset's): a chat runs with Orca's own chat settings. Start it in a terminal"
                ));
            }
        }
    }
    if out.contains_key("effort") && !out.contains_key("model") {
        return Err("a chat in Orca takes an effort only with a model: give --model too".into());
    }
    Ok(out)
}

/// Whether a `terminal.wait` answer (`{"wait": {...}}`) says the agent takes input; the reason when it doesn't.
pub fn waited(r: &Value, within: Duration) -> Result<(), String> {
    let Some(r) = r.get("wait") else {
        return Err("Orca's answer to terminal.wait had no `wait`".into());
    };
    if r.get("satisfied").and_then(Value::as_bool) == Some(true) {
        return Ok(());
    }
    Err(match r.get("blockedReason").and_then(Value::as_str) {
        Some(why) => format!("the agent is waiting on a person ({why}), so its first prompt wasn't typed"),
        None if r.get("exitCode").is_some_and(|c| !c.is_null()) => "the agent exited before it took input".into(),
        None => format!("the agent didn't take input within {} s", within.as_secs()),
    })
}

/// The worktree whose folder holds `cwd`: the deepest one, so a nested worktree wins over the repository around it.
pub fn enclosing<'a>(worktrees: &'a [Worktree], cwd: &str) -> Option<&'a Worktree> {
    let cwd = Path::new(cwd);
    worktrees
        .iter()
        .filter(|w| !w.path.is_empty() && cwd.starts_with(&w.path))
        .max_by_key(|w| Path::new(&w.path).components().count())
}

fn not_in_a_worktree(cwd: &str, worktrees: &[Worktree]) -> String {
    let mut known: Vec<&str> = worktrees.iter().map(|w| w.path.as_str()).filter(|p| !p.is_empty()).collect();
    known.sort();
    known.dedup();
    let shown: Vec<&str> = known.iter().take(5).copied().collect();
    match shown.len() {
        0 => format!("{cwd} isn't in an Orca worktree, and this Orca has none: add the repository in Orca first"),
        n => format!(
            "{cwd} isn't in an Orca worktree: add it in Orca first, or start in one of {}{}",
            shown.join(", "),
            if known.len() > n { ", …" } else { "" }
        ),
    }
}

/// `program` and its arguments as one command line for the terminal's shell, each word quoted.
pub fn shell_command(program: &str, args: &[String]) -> String {
    std::iter::once(program).chain(args.iter().map(String::as_str)).map(shell_word).collect::<Vec<_>>().join(" ")
}

fn shell_word(w: &str) -> String {
    if !w.is_empty() && w.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=:@%+,".contains(c)) {
        return w.to_string();
    }
    format!("'{}'", w.replace('\'', "'\\''"))
}

/// Whether an `agent.send` answer says the chat took the message.
pub fn chat_sent(r: &Value) -> Result<(), Failure> {
    match r.get("status").and_then(Value::as_str) {
        Some("accepted") => Ok(()),
        Some("refused") => Err(Failure::Other(format!(
            "Orca refused the message: {}",
            r.get("message").and_then(Value::as_str).unwrap_or("no reason given")
        ))),
        _ => Err(Failure::Other(format!("Orca's answer to agent.send isn't what this plugin expects: {r}"))),
    }
}

/// The envelope Orca's Stop takes for a chat: an operation ID (`<ms, 13 digits>-<32 hex>`) and a fingerprint of the
/// call, the SHA-256 of its fields as sorted JSON. A Stop doesn't check the fence, which must still be positive.
pub fn cancel_envelope(session: &str, now_ms: u128) -> Value {
    let payload = json!({"fields": {}, "method": "agentSession.cancel", "sessionId": session});
    json!({
        "sessionId": session,
        "clientOperationId": format!("{now_ms:013}-{}", uuid().replace('-', "")),
        "expectedRuntimeFence": 1,
        "payloadFingerprint": hex::encode(Sha256::digest(payload.to_string().as_bytes())),
    })
}

fn now_ms() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or_default()
}

/// A random UUID (version 4), from the standard library's own random seed and the clock.
pub fn uuid() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
    h.write_u64(next_id());
    let seed = format!("{}-{}-{}", h.finish(), std::process::id(), next_id());
    let mut b: [u8; 16] = Sha256::digest(seed.as_bytes())[..16].try_into().unwrap_or_default();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let x = hex::encode(b);
    format!("{}-{}-{}-{}-{}", &x[0..8], &x[8..12], &x[12..16], &x[16..20], &x[20..32])
}

/// A `terminal.read` answer's rows (`tail`).
fn rows_of(t: &Value) -> Vec<String> {
    t.get("tail")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
        .unwrap_or_default()
}

/// A screen read (`{"terminal": {status, tail, source}}`) as its rows and whether the program exited. A host that
/// can't render the screen (`screen-unavailable`, or an older Orca that answers with its output instead) is a
/// failure, not an empty screen.
pub fn screen_of(r: &Value) -> Result<(Vec<String>, bool), Failure> {
    let t =
        r.get("terminal").ok_or_else(|| Failure::Other("Orca's answer to terminal.read had no `terminal`".into()))?;
    match t.get("source").and_then(Value::as_str) {
        Some("screen") => {}
        Some("screen-unavailable") => return Err(Failure::Other("Orca can't show this terminal's screen".into())),
        _ => return Err(Failure::Other("this Orca doesn't read a terminal's screen: update Orca".into())),
    }
    Ok((rows_of(t), t.get("status").and_then(Value::as_str) == Some("exited")))
}

/// Whether a `terminal.send` answer (`{"send": {...}}`) says the text went in.
pub fn sent(r: &Value) -> Result<(), Failure> {
    let Some(r) = r.get("send") else {
        return Err(Failure::Other("Orca's answer to terminal.send had no `send`".into()));
    };
    if r.get("accepted").and_then(Value::as_bool) == Some(false) {
        let why = match r.get("refusedReason").and_then(Value::as_str) {
            Some("permission" | "approval-unseen") => "it's waiting on a person (a permission prompt)".to_string(),
            Some("no-agent") => "no agent is running in that terminal".to_string(),
            Some(other) => other.to_string(),
            // Orca gave no reason: its answer is the only clue to what held the text back.
            None => format!("Orca didn't accept the text and gave no reason: {r}"),
        };
        return Err(Failure::Other(why));
    }
    if let Some(held) = r.pointer("/prompt/submit/withheldFor") {
        let why = held.as_str().unwrap_or("something on the screen");
        return Err(Failure::Pasted(format!(
            "the text was pasted but Orca didn't press Return ({why}): it's waiting in the agent's input box"
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------- Claude Code's sessions

/// Claude Code registers every interactive session in `<claude dir>/sessions/<pid>.json`.
pub use fleetlayer_plugin::claude::{Registration, registrations as claude_registrations};

/// The Orca terminal a process runs in, from the variables Orca gives every terminal: its pane (`ORCA_PANE_KEY`,
/// which survives a re-minted handle) and its handle (`ORCA_TERMINAL_HANDLE`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Place {
    pub pane_key: Option<String>,
    pub handle: Option<String>,
    /// A chat's session (`ORCA_AGENT_SESSION_ID`): Orca's chat panel runs its agent with that and no terminal.
    pub chat: Option<String>,
    /// Whether the process is Claude Code itself (its name is `claude`), not a shell or tool that inherited the pane's
    /// variables and took the PID of a registration whose Claude Code has gone.
    pub claude: bool,
}

/// Whether a process's name (its first argument, as `ps` shows it) is Claude Code's.
pub fn is_claude(argv0: &str) -> bool {
    argv0.rsplit('/').next() == Some("claude")
}

pub fn place_in(environ: &[u8]) -> Place {
    let mut p = Place::default();
    for var in environ.split(|b| *b == 0) {
        let var = String::from_utf8_lossy(var);
        if let Some(v) = var.strip_prefix("ORCA_PANE_KEY=") {
            p.pane_key = Some(v.to_string());
        } else if let Some(v) = var.strip_prefix("ORCA_TERMINAL_HANDLE=") {
            p.handle = Some(v.to_string());
        } else if let Some(v) = var.strip_prefix("ORCA_AGENT_SESSION_ID=") {
            p.chat = Some(v.to_string());
        }
    }
    p
}

/// A process's place, read from its environment: `/proc` on Linux, `ps` on macOS (which shows the environment of the
/// user's own processes). None for a process of another user or one that's gone.
pub fn place_of(pid: u32) -> Option<Place> {
    if cfg!(target_os = "linux") {
        let mut place = std::fs::read(format!("/proc/{pid}/environ")).ok().map(|e| place_in(&e))?;
        let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        place.claude = cmdline.split(|b| *b == 0).next().is_some_and(|a| is_claude(&String::from_utf8_lossy(a)));
        return Some(place);
    }
    let out = std::process::Command::new("/bin/ps")
        .args(["-E", "-ww", "-o", "command=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    // `ps` runs the variables together with spaces: Orca's values hold none.
    let text = String::from_utf8_lossy(&out.stdout).replace(' ', "\0");
    let mut place = place_in(text.as_bytes());
    place.claude = text.split('\0').next().is_some_and(is_claude);
    Some(place)
}

/// Claude Code's session in an agent's terminal or chat: the registration whose process runs in that pane, or for
/// that chat. When several do, the one whose process is Claude Code itself: a registration left by a Claude Code
/// that has gone can name a PID a shell or tool in the same pane took since, and that process has the pane's
/// variables too.
pub fn claude_session(a: &Agent, placed: &[(Registration, Place)], known: &[String]) -> Option<String> {
    let here = |p: &Place| match &a.chat {
        Some(chat) => p.chat.as_deref().is_some_and(|c| c == chat || a.handle.strip_prefix(CHAT) == Some(c)),
        None => p.pane_key.as_deref() == Some(a.pane_key.as_str()) || p.handle.as_deref() == Some(a.handle.as_str()),
    };
    let (r, _) = placed.iter().find(|(_, p)| p.claude && here(p)).or_else(|| placed.iter().find(|(_, p)| here(p)))?;
    Some(
        fleetlayer_plugin::claude::shown_session(
            &r.session_id,
            r.parked_job_id.as_deref(),
            known.iter().map(String::as_str),
        )
        .to_string(),
    )
}

/// Claude Code's directory: `CLAUDE_CONFIG_DIR`, else `~/.claude`.
pub fn claude_dir(home: &Path) -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).unwrap_or_else(|| home.join(".claude"))
}

/// A configured path with a leading `~` as a path in the person's home; any other path as it is.
pub fn expand_home(home: &Path, p: PathBuf) -> PathBuf {
    match p.strip_prefix("~") {
        Ok(rest) => home.join(rest),
        Err(_) => p,
    }
}

// ---------------------------------------------------------------- Orca's PermissionRequest hook

/// Whether Claude Code's settings carry a PermissionRequest hook of Orca's (it runs `~/.orca/agent-hooks/…`).
///
/// Claude Code switches `CLAUDE_CODE_EVEN_MORE_DANGEROUSLY_SKIP_PERMISSIONS` off in every session where a
/// PermissionRequest hook is configured, so Orca's hook does that to every Claude Code session using this settings
/// file, inside Orca or not. Fleetlayer never takes another program's hook out (that would switch off what Orca
/// does with it); the plugin only says so.
pub fn orca_permission_hook(settings: &Value) -> bool {
    settings.pointer("/hooks/PermissionRequest").and_then(Value::as_array).is_some_and(|entries| {
        entries.iter().any(|e| {
            e["hooks"].as_array().is_some_and(|hs| {
                hs.iter().any(|h| h["command"].as_str().is_some_and(|c| c.contains("/.orca/agent-hooks/")))
            })
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strs(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    /// A chat takes a model and an effort; the tab's name and the MCP server don't apply; a permission mode or any
    /// other argument refuses the chat rather than running without it (sc-12206 item 7).
    #[test]
    fn a_chat_takes_a_model_and_an_effort_and_refuses_a_permission_mode() {
        let ok = chat_options(&strs(&["--name", "review", "--mcp-config", "{}", "--model", "opus", "--effort=high"]));
        assert_eq!(
            ok.unwrap().into_iter().collect::<Vec<_>>(),
            [("effort".to_string(), "high".to_string()), ("model".to_string(), "opus".to_string())]
        );
        assert!(chat_options(&[]).unwrap().is_empty());
        for args in
            [&["--dangerously-skip-permissions"][..], &["--permission-mode", "auto"], &["--name", "x", "--bare"]]
        {
            let e = chat_options(&strs(args)).unwrap_err();
            assert!(e.contains("Start it in a terminal"), "{e}");
        }
        assert!(chat_options(&strs(&["--permission-mode", "auto"])).unwrap_err().contains("not --permission-mode"));
        assert!(chat_options(&strs(&["--disallowedTools", "Bash"])).unwrap_err().contains("node.yaml"));
        assert!(chat_options(&strs(&["--effort", "high"])).unwrap_err().contains("only with a model"));
        for args in
            [&["--name", "--dangerously-skip-permissions"][..], &["-n", "--permission-mode", "auto"], &["--model"]]
        {
            let e = chat_options(&strs(args)).unwrap_err();
            assert!(e.contains("has no value of its own"), "{args:?}: {e}");
        }
    }

    /// agent.launch's answer: a chat by its session ID, or the terminal opened in its place, with Orca's reason.
    #[test]
    fn a_launch_answer_names_its_chat_or_the_terminal_in_its_place() {
        let chat = json!({"outcome": {"kind": "structured", "sessionId": "s-1", "handle": "orca_session_id:s-1"},
            "worktreeId": "w", "receipt": {"mode": "structured", "preferred": "structured", "reason": "requested", "detail": "asked"}});
        assert_eq!(launched(&chat).unwrap(), Launched::Chat("s-1".into()));
        let terminal = json!({"outcome": {"kind": "terminal", "handle": "term_9", "paneKey": "t:1"},
            "receipt": {"mode": "terminal", "preferred": "structured", "reason": "x", "detail": "chats are off on this host"}});
        assert_eq!(
            launched(&terminal).unwrap(),
            Launched::Terminal { handle: "term_9".into(), why: "chats are off on this host".into() }
        );
        assert!(launched(&json!({"outcome": {}})).is_err());
    }

    fn terminal(handle: &str, tab: &str, leaf: &str, title: Option<&str>, pane_title: Option<&str>) -> Terminal {
        Terminal {
            handle: handle.into(),
            worktree_path: "/src/app".into(),
            tab_id: tab.into(),
            leaf_id: leaf.into(),
            title: title.map(Into::into),
            pane_title: pane_title.map(Into::into),
            connected: true,
            agent_identity: Some("claude".into()),
            execution_host_id: Some("local".into()),
        }
    }

    #[test]
    fn a_session_opens_in_the_deepest_worktree_around_its_folder() {
        let w = |id: &str, path: &str| Worktree {
            worktree_id: id.into(),
            repo: String::new(),
            path: path.into(),
            branch: String::new(),
            display_name: String::new(),
            agents: vec![],
        };
        let all = [w("repo", "/src/app"), w("nested", "/src/app/.worktrees/fix"), w("other", "/src/application")];
        assert_eq!(enclosing(&all, "/src/app/crates/x").map(|w| w.worktree_id.as_str()), Some("repo"));
        assert_eq!(enclosing(&all, "/src/app/.worktrees/fix/src").map(|w| w.worktree_id.as_str()), Some("nested"));
        assert_eq!(
            enclosing(&all, "/src/application").map(|w| w.worktree_id.as_str()),
            Some("other"),
            "whole folders only"
        );
        assert!(enclosing(&all, "/tmp").is_none());
        assert!(not_in_a_worktree("/tmp", &all).contains("add it in Orca first, or start in one of /src/app"));
        assert!(not_in_a_worktree("/tmp", &[]).contains("this Orca has none"));
    }

    #[test]
    fn the_agents_command_line_is_quoted_for_the_shell() {
        let args = vec![
            "--name".to_string(),
            "fix login".to_string(),
            "--resume".to_string(),
            "a1-b2".to_string(),
            "it's".to_string(),
        ];
        assert_eq!(
            shell_command("/usr/local/bin/claude", &args),
            "/usr/local/bin/claude --name 'fix login' --resume a1-b2 'it'\\''s'"
        );
        assert_eq!(shell_command("codex", &["".to_string(), "$HOME".to_string()]), "codex '' '$HOME'");
    }

    #[test]
    fn orcas_states_read_in_the_fleets_words() {
        assert_eq!(status("working"), Status::Working);
        assert_eq!(status("blocked"), Status::Blocked, "a permission prompt");
        assert_eq!(status("waiting"), Status::Blocked, "Orca's needs-you: a question the agent asked");
        assert_eq!(status("done"), Status::Done);
        assert_eq!(status("something-new"), Status::Unknown);
    }

    #[test]
    fn names_follow_what_orca_shows() {
        let t = terminal("term_0123abcd-ef", "tab1", "leaf1", Some("✳ Fix login"), None);
        assert_eq!(tab_name("fix-login", &t, false), "fix-login", "one agent: the worktree's name");
        assert_eq!(tab_name("fix-login", &t, true), "fix-login/Fix login", "several: after the agent's title");
        let untitled = terminal("term_0123abcd-ef", "tab1", "leaf1", None, None);
        assert_eq!(tab_name("fix-login", &untitled, true), "fix-login/term-0123abcd");
        let named = terminal("term_x", "tab1", "leaf1", Some("✳ Fix login"), Some("reviewer"));
        assert_eq!(tab_name("fix-login", &named, true), "reviewer", "a pane the person named");
        assert_eq!(clean_title("⠂ Fix login"), Some("Fix login".into()));
        assert_eq!(clean_title("✳ "), None);
    }

    #[test]
    fn agents_are_rows_with_a_live_terminal() {
        let ps = json!({"worktrees": [{
            "worktreeId": "wt1", "repo": "app", "path": "/src/app", "branch": "fix-login", "displayName": "fix-login",
            "agents": [
                {"paneKey": "tab1:leaf1", "address": "term_a", "state": "working", "agentType": "claude",
                 "stateStartedAt": 1765190000000.0},
                // Its handle was re-minted: found again by its pane.
                {"paneKey": "tab2:leaf2", "address": "term_old", "state": "waiting", "agentType": "codex"},
                // A chat view, no terminal.
                {"paneKey": "chat:1", "address": "chat_1", "state": "done", "agentType": "claude"},
            ]}],
            "hostScope": {"hostIds": ["local"], "omittedHostIds": ["runtime:box"]}});
        let list = json!({"terminals": [
            {"handle": "term_a", "worktreeId": "wt1", "worktreePath": "/src/app", "tabId": "tab1", "leafId": "leaf1",
             "title": "✳ Fix login", "connected": true, "agentIdentity": "claude", "executionHostId": "local"},
            {"handle": "term_b", "worktreeId": "wt1", "worktreePath": "/src/app", "tabId": "tab2", "leafId": "leaf2",
             "title": null, "connected": true},
            {"handle": "term_c", "worktreeId": "wt1", "worktreePath": "/src/app", "tabId": "tab3", "leafId": "leaf3",
             "title": "zsh", "connected": true},
        ], "totalCount": 3, "truncated": false});
        let (worktrees, scope) = parse_ps(&ps).unwrap();
        let terminals = parse_terminals(&list).unwrap();
        let found = agents(&worktrees, &terminals);
        assert_eq!(scope.omitted_host_ids, ["runtime:box"]);
        assert_eq!(found.len(), 2, "the chat and the plain shell aren't sessions: {found:?}");
        assert_eq!(found[0].handle, "term_a");
        assert_eq!(found[0].tab, "fix-login/Fix login");
        assert_eq!(found[0].harness, "claude");
        assert_eq!(found[0].status, Status::Working);
        assert_eq!(found[0].status_since_ms, Some(1_765_190_000_000));
        assert_eq!(found[1].handle, "term_b", "the live handle, not the stale one");
        assert_eq!(found[1].harness, "codex");
        assert_eq!(found[1].status, Status::Blocked);
    }

    #[test]
    fn chats_in_orcas_chat_panel_are_sessions_too() {
        let ps = json!({"worktrees": [{
        "worktreeId": "wt1", "repo": "app", "path": "/src/app", "branch": "fix-login", "displayName": "fix-login",
        "agents": [
            {"paneKey": "structured-agent-session-c-now:9f", "address": "orca_session_id:c-now",
             "orcaSessionId": "c-root", "state": "blocked", "agentType": "claude", "conversationName": "Fix login",
             "stateStartedAt": 1765190000000.0, "structuredHostOwned": true},
        ]}, {
        "worktreeId": "wt2", "repo": "app", "path": "/src/app2", "branch": "docs", "displayName": "",
        "agents": [
            {"paneKey": "structured-agent-session-d:1", "address": "orca_session_id:d", "state": "working",
             "agentType": "claude"},
            {"paneKey": "tab1:leaf1", "address": "term_a", "state": "done", "agentType": "codex"},
        ]}]});
        let list = json!({"terminals": [{"handle": "term_a", "worktreePath": "/src/app2", "tabId": "tab1",
            "leafId": "leaf1", "title": "codex", "connected": true}]});
        let (worktrees, _) = parse_ps(&ps).unwrap();
        let found = agents(&worktrees, &parse_terminals(&list).unwrap());
        assert_eq!(found.len(), 3, "{found:?}");
        let c = &found[0];
        assert_eq!(c.handle, "orca_session_id:c-root", "addressed by its conversation, which outlives a /clear");
        assert_eq!(c.chat.as_deref(), Some("c-now"));
        assert_eq!((c.tab.as_str(), c.cwd.as_str(), c.harness.as_str()), ("fix-login", "/src/app", "claude"));
        assert_eq!(c.status, Status::Blocked);
        assert_eq!(c.status_since_ms, Some(1_765_190_000_000));
        // Two agents in one worktree: each named after it, the untitled chat by its ID.
        assert_eq!(found[1].handle, "orca_session_id:d");
        assert_eq!(found[1].tab, "docs/chat-d");
        assert_eq!(found[2].handle, "term_a");
        assert_eq!(found[2].tab, "docs/codex");
    }

    #[test]
    fn a_chat_takes_a_message_orca_accepted() {
        assert_eq!(chat_sent(&json!({"status": "accepted", "receipt": {"delivery": "admitted_queued"}})), Ok(()));
        let refused = chat_sent(&json!({"status": "refused", "code": "agent_remote", "message": "on another host"}));
        assert_eq!(refused, Err(Failure::Other("Orca refused the message: on another host".into())));
        assert!(chat_sent(&json!({"send": {"accepted": true}})).is_err());
    }

    #[test]
    fn a_chats_stop_carries_orcas_fingerprint() {
        let e = cancel_envelope("c-now", 1_765_190_000_000);
        assert_eq!(e["sessionId"], "c-now");
        let op = e["clientOperationId"].as_str().unwrap();
        assert!(op.starts_with("1765190000000-") && op.len() == 14 + 32, "{op}");
        // sha256('{"fields":{},"method":"agentSession.cancel","sessionId":"c-now"}'), as Orca canonicalises it.
        let canonical = r#"{"fields":{},"method":"agentSession.cancel","sessionId":"c-now"}"#;
        assert_eq!(e["payloadFingerprint"], hex::encode(Sha256::digest(canonical.as_bytes())));
        assert_eq!(e["expectedRuntimeFence"], 1);
        let id = uuid();
        assert_eq!((id.len(), &id[14..15]), (36, "4"), "{id}");
        assert_ne!(uuid(), id);
    }

    #[tokio::test]
    async fn a_chat_opens_under_the_name_it_was_given() {
        let ps = json!({"worktrees": [{"worktreeId": "w1", "path": "/src/app", "agents": []}]});
        let launch = json!({"outcome": {"kind": "structured", "sessionId": "s-new"}});
        let (_dir, orca, mut seen) = fake_orca(vec![
            ("worktree.ps", ps.clone()),
            ("agent.launch", launch.clone()),
            ("agentSession.rename", json!({"name": "orca chat check", "applied": true})),
        ])
        .await;
        let options = std::collections::BTreeMap::new();
        assert_eq!(orca.open_chat("orca chat check", "/src/app", Some("hi"), &options).await.unwrap(), "s-new");
        let mut calls = vec![];
        while let Ok(c) = seen.try_recv() {
            calls.push(c);
        }
        let rename = calls.iter().find(|c| c["method"] == "agentSession.rename").expect("the chat is named");
        assert_eq!(rename["params"], json!({"sessionId": "s-new", "name": "orca chat check"}));

        // An Orca that can't name it still opens the chat.
        let (_dir, orca, _) = fake_orca(vec![("worktree.ps", ps), ("agent.launch", launch)]).await;
        assert_eq!(orca.open_chat("review", "/src/app", None, &options).await.unwrap(), "s-new");
    }

    #[tokio::test]
    async fn a_chat_is_messaged_stopped_and_closed_through_orcas_chat_methods() {
        let send = json!({"status": "accepted", "receipt": {"delivery": "admitted_submitted"}});
        let (_dir, orca, mut seen) = fake_orca(vec![
            ("agent.send", send),
            ("agentSession.cancel", json!({"ok": true, "value": {"cancelled": true}})),
            ("agentSession.close", json!({"ok": true})),
        ])
        .await;
        let chat = Agent {
            handle: format!("{CHAT}c-root"),
            chat: Some("c-now".into()),
            pane_key: String::new(),
            worktree: "x".into(),
            repo: String::new(),
            cwd: "/".into(),
            tab: "x".into(),
            harness: "claude".into(),
            status: Status::Working,
            status_since_ms: None,
            session_id: None,
            host: None,
        };
        orca.message(&chat, "hello").await.unwrap();
        orca.stop(&chat).await.unwrap();
        orca.close_agent(&chat).await.unwrap();
        let mut calls = vec![];
        while let Ok(c) = seen.try_recv() {
            calls.push(c);
        }
        let seen = calls;
        assert_eq!(seen[0]["method"], "agent.send");
        assert_eq!(seen[0]["params"], json!({"id": "orca_session_id:c-root", "text": "hello"}));
        assert_eq!(seen[0]["orchestrationRequestId"].as_str().map(str::len), Some(36), "keyed, as Orca requires");
        assert_eq!(seen[1]["params"]["envelope"]["sessionId"], "c-now");
        assert_eq!(seen[2]["params"], json!({"sessionId": "c-now"}));
    }

    #[test]
    fn a_closed_terminal_is_no_session() {
        let ps = json!({"worktrees": [{"worktreeId": "wt1", "displayName": "x", "agents": [
            {"paneKey": "t:l", "address": "term_a", "state": "done", "agentType": "claude"}]}]});
        let list = json!({"terminals": [{"handle": "term_a", "tabId": "t", "leafId": "l", "connected": false}]});
        assert!(agents(&parse_ps(&ps).unwrap().0, &parse_terminals(&list).unwrap()).is_empty());
    }

    #[test]
    fn answers_sort_into_kinds() {
        assert_eq!(answer("m", json!({"id": "1", "ok": true, "result": {"a": 1}})), Ok(json!({"a": 1})));
        let gone = answer("terminal.send", json!({"ok": false, "error": {"code": "terminal_gone", "message": "gone"}}));
        assert!(matches!(gone, Err(Failure::NotHere(_))), "{gone:?}");
        let other =
            answer("terminal.send", json!({"ok": false, "error": {"code": "invalid_argument", "message": "bad"}}));
        assert_eq!(other, Err(Failure::Other("Orca refused terminal.send: bad (invalid_argument)".into())));
    }

    #[test]
    fn a_send_orca_held_back_is_a_failure() {
        assert_eq!(sent(&json!({"send": {"handle": "h", "accepted": true, "bytesWritten": 5}})), Ok(()));
        let held = sent(
            &json!({"send": {"accepted": true, "prompt": {"submit": {"pastedAt": 1, "withheldFor": "agent-approval-prompt"}}}}),
        );
        assert!(matches!(held, Err(Failure::Pasted(ref m)) if m.contains("agent-approval-prompt")), "{held:?}");
        let refused = sent(&json!({"send": {"accepted": false, "refusedReason": "permission"}}));
        assert!(refused.unwrap_err().message().contains("waiting on a person"));
        // With no reason, Orca's answer is shown: it's the only clue.
        let bare = sent(&json!({"send": {"handle": "h", "accepted": false, "bytesWritten": 0}}));
        assert!(bare.unwrap_err().message().contains("\"bytesWritten\":0"));
        // Orca wraps the answer: a bare one, as the first version of this plugin expected, isn't taken as sent.
        assert!(matches!(sent(&json!({"accepted": true})), Err(Failure::Other(_))));
        assert!(waited(&json!({"satisfied": true}), Duration::from_secs(1)).is_err());
        let entered = sent(&json!({"send": {"accepted": true, "prompt": {"submit": {"pastedAt": 1, "enteredAt": 2}}}}));
        assert_eq!(entered, Ok(()));
    }

    #[test]
    fn a_process_knows_its_terminal_from_its_environment() {
        let env = b"HOME=/h\0ORCA_PANE_KEY=tab1:leaf1\0ORCA_TERMINAL_HANDLE=term_a\0PATH=/bin\0";
        assert_eq!(
            place_in(env),
            Place { pane_key: Some("tab1:leaf1".into()), handle: Some("term_a".into()), ..Place::default() }
        );
        let chat = b"ORCA_STRUCTURED_SESSION=1\0ORCA_AGENT_SESSION_ID=s-2\0";
        assert_eq!(place_in(chat), Place { chat: Some("s-2".into()), ..Place::default() });
        assert_eq!(place_in(b"HOME=/h\0"), Place::default());
        // Our own process on Linux: no Orca variables (unless the tests run inside Orca).
        if cfg!(target_os = "linux") && std::env::var_os("ORCA_TERMINAL_HANDLE").is_none() {
            assert_eq!(place_of(std::process::id()), Some(Place::default()));
        }
    }

    #[test]
    fn claude_codes_session_is_found_by_its_pane() {
        let a = Agent {
            handle: "term_new".into(),
            chat: None,
            pane_key: "tab1:leaf1".into(),
            worktree: "x".into(),
            repo: String::new(),
            cwd: "/".into(),
            tab: "x".into(),
            harness: "claude".into(),
            status: Status::Idle,
            status_since_ms: None,
            session_id: None,
            host: None,
        };
        let reg = |pid, id: &str| Registration { pid, session_id: id.into(), parked_job_id: None, entrypoint: None };
        let at = |pane: &str, handle: &str| Place {
            pane_key: Some(pane.into()),
            handle: Some(handle.into()),
            ..Place::default()
        };
        let known = vec!["s1".to_string(), "s2".to_string()];
        let placed = vec![(reg(1, "s1"), at("tab9:leaf9", "term_other")), (reg(2, "s2"), at("tab1:leaf1", "term_old"))];
        assert_eq!(claude_session(&a, &placed, &known), Some("s2".into()), "its pane, though its handle was re-minted");
        let by_handle = vec![(reg(3, "s3"), Place { handle: Some("term_new".into()), ..Place::default() })];
        assert_eq!(claude_session(&a, &by_handle, &known), Some("s3".into()));
        assert_eq!(claude_session(&a, &placed[..1], &known), None, "no process in that pane");

        // A stale registration whose PID a shell in the same pane took since loses to Claude Code's own (F04), in
        // either order; with no Claude Code there, the pane's match still counts.
        let claude = |p: Place| Place { claude: true, ..p };
        let shell = (reg(7, "stale"), at("tab1:leaf1", "term_new"));
        let live = (reg(8, "live"), claude(at("tab1:leaf1", "term_new")));
        assert_eq!(claude_session(&a, &[shell.clone(), live.clone()], &known), Some("live".into()));
        assert_eq!(claude_session(&a, &[live, shell.clone()], &known), Some("live".into()));
        assert_eq!(claude_session(&a, &[shell], &known), Some("stale".into()));
        assert!(is_claude("claude") && is_claude("/home/a/.local/bin/claude"));
        assert!(!is_claude("bash") && !is_claude("/bin/claude-wrapper") && !is_claude(""));

        // A chat's agent is found by the chat's session, now or as it began (before a /clear).
        let chat = Agent { handle: format!("{CHAT}c-root"), chat: Some("c-now".into()), ..a };
        let in_chat = |id: &str| Place { chat: Some(id.into()), ..Place::default() };
        let placed = vec![(reg(4, "s4"), in_chat("c-other")), (reg(5, "s5"), in_chat("c-now"))];
        assert_eq!(claude_session(&chat, &placed, &known), Some("s5".into()));
        assert_eq!(claude_session(&chat, &[(reg(6, "s6"), in_chat("c-root"))], &known), Some("s6".into()));
        assert_eq!(claude_session(&chat, &placed[..1], &known), None);
    }

    #[test]
    fn orcas_permission_hook_is_seen_and_no_one_elses() {
        let orca = json!({"hooks": {"PermissionRequest": [{"matcher": "*", "hooks": [
            {"type": "command", "command": "/bin/sh \"$HOME\"/.orca/agent-hooks/claude-hook.sh", "timeout": 130}]}]}});
        assert!(orca_permission_hook(&orca));
        let other = json!({"hooks": {"PermissionRequest": [{"hooks": [{"type": "command", "command": "my-hook"}]}],
            "Stop": [{"hooks": [{"command": "~/.orca/agent-hooks/claude-hook.sh"}]}]}});
        assert!(!orca_permission_hook(&other), "another program's PermissionRequest hook, Orca's on another event");
        assert!(!orca_permission_hook(&json!({})));
    }

    #[test]
    fn user_data_follows_orcas_own_rules() {
        let home = Path::new("/home/a");
        if std::env::var_os("ORCA_USER_DATA_PATH").is_none() && std::env::var_os("XDG_CONFIG_HOME").is_none() {
            let expected = if cfg!(target_os = "macos") {
                "/home/a/Library/Application Support/orca"
            } else {
                "/home/a/.config/orca"
            };
            assert_eq!(user_data(home), PathBuf::from(expected));
        }
    }

    /// A stand-in for Orca's runtime: the file the CLI reads, and a socket answering a fixed result per method.
    async fn fake_orca(
        answers: Vec<(&'static str, Value)>,
    ) -> (tempfile::TempDir, Orca, tokio::sync::mpsc::UnboundedReceiver<Value>) {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("o-1-abcd.sock");
        std::fs::write(
            dir.path().join("orca-runtime.json"),
            json!({"runtimeId": "r", "pid": 1, "authToken": "secret-token",
                   "transports": [{"kind": "unix", "endpoint": sock}]})
            .to_string(),
        )
        .unwrap();
        let listener = tokio::net::UnixListener::bind(&sock).unwrap();
        let (seen_tx, seen) = tokio::sync::mpsc::unbounded_channel();
        let answers: HashMap<&str, Value> = answers.into_iter().collect();
        tokio::spawn(async move {
            while let Ok((s, _)) = listener.accept().await {
                let (r, mut w) = s.into_split();
                let mut lines = BufReader::new(r).lines();
                while let Ok(Some(l)) = lines.next_line().await {
                    let req: Value = serde_json::from_str(&l).unwrap();
                    let _ = seen_tx.send(req.clone());
                    let reply = if req["authToken"] != "secret-token" {
                        json!({"id": req["id"], "ok": false, "error": {"code": "unauthorized", "message": "no"}})
                    } else {
                        match answers.get(req["method"].as_str().unwrap_or("")) {
                            Some(result) => json!({"id": req["id"], "ok": true, "result": result}),
                            None => {
                                json!({"id": req["id"], "ok": false, "error": {"code": "method_not_found", "message": "unknown"}})
                            }
                        }
                    };
                    w.write_all(b"{\"_keepalive\":true}\n").await.unwrap();
                    w.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
                }
            }
        });
        let orca = Orca { user_data: dir.path().to_path_buf() };
        (dir, orca, seen)
    }

    #[tokio::test]
    async fn it_speaks_orcas_socket_protocol() {
        let ps = json!({"worktrees": [{"worktreeId": "wt1", "displayName": "fix-login", "path": "/src/app", "agents": [
            {"paneKey": "t:l", "address": "term_a", "state": "done", "agentType": "codex"}]}]});
        let list = json!({"terminals": [{"handle": "term_a", "tabId": "t", "leafId": "l", "connected": true}]});
        let send = json!({"send": {"handle": "term_a", "accepted": true, "bytesWritten": 6}});
        let (_dir, orca, mut seen) = fake_orca(vec![
            ("worktree.ps", ps),
            ("terminal.list", list),
            ("terminal.send", send),
            ("terminal.close", json!({})),
        ])
        .await;
        let snap = orca.snapshot(Path::new("/nonexistent")).await.unwrap();
        assert_eq!(snap.agents.len(), 1);
        assert_eq!(snap.agents[0].tab, "fix-login");
        assert_eq!(snap.agents[0].status, Status::Done);
        orca.type_message("term_a", "hello\nthere").await.unwrap();
        orca.interrupt("term_a").await.unwrap();
        orca.close("term_a").await.unwrap();
        let mut requests = vec![];
        while let Ok(r) = seen.try_recv() {
            requests.push(r);
        }
        let methods: Vec<&str> = requests.iter().map(|r| r["method"].as_str().unwrap()).collect();
        assert_eq!(methods, ["worktree.ps", "terminal.list", "terminal.send", "terminal.send", "terminal.close"]);
        assert_eq!(
            requests[2]["params"],
            json!({"terminal": "term_a", "text": "hello\nthere", "enter": true, "agentPrompt": true})
        );
        assert_eq!(requests[3]["params"], json!({"terminal": "term_a", "text": "\u{1b}"}), "Esc, without Return");
        assert!(requests.iter().all(|r| r["authToken"] == "secret-token"));
        let unknown = orca.call("nope", json!({})).await;
        assert!(matches!(unknown, Err(Failure::Other(ref m)) if m.contains("method_not_found")), "{unknown:?}");
    }

    #[tokio::test]
    async fn a_session_opens_in_its_worktree_named_and_in_the_background() {
        let ps = json!({"worktrees": [{"worktreeId": "wt-9", "path": "/src/app", "displayName": "app", "agents": []}]});
        let created = json!({"terminal": {"handle": "term_new", "worktreeId": "wt-9", "title": "reviewer"}});
        let waited = json!({"wait": {"handle": "term_new", "condition": "tui-idle", "satisfied": true, "status": "running", "exitCode": null}});
        let (_dir, orca, mut seen) =
            fake_orca(vec![("worktree.ps", ps), ("terminal.create", created), ("terminal.wait", waited)]).await;
        let env = std::collections::BTreeMap::from([("CLAUDE_CONFIG_DIR".to_string(), "/h/.claude-b".to_string())]);
        let handle = orca
            .open("reviewer", "/src/app/crates", "claude", &["--name".into(), "reviewer".into()], &env)
            .await
            .unwrap();
        assert_eq!(handle, "term_new");
        orca.wait_ready("term_new", Duration::from_secs(5)).await.unwrap();
        let mut requests = vec![];
        while let Ok(r) = seen.try_recv() {
            requests.push(r);
        }
        let create = requests.iter().find(|r| r["method"] == "terminal.create").unwrap();
        assert_eq!(
            create["params"],
            json!({"worktree": "id:wt-9", "cwd": "/src/app/crates", "command": "claude --name reviewer",
                   "env": {"CLAUDE_CONFIG_DIR": "/h/.claude-b"}, "title": "reviewer", "presentation": "background"})
        );
        // The fake has no setPaneTitle (as `orca serve`): the open still succeeds.
        assert!(requests.iter().any(|r| r["method"] == "terminal.setPaneTitle" && r["params"]["title"] == "reviewer"));
        let wait = requests.iter().find(|r| r["method"] == "terminal.wait").unwrap();
        assert_eq!(wait["params"], json!({"terminal": "term_new", "for": "tui-idle", "timeoutMs": 5000}));
        let outside = orca.open("x", "/tmp", "claude", &[], &Default::default()).await.unwrap_err();
        assert!(outside.message().contains("isn't in an Orca worktree"), "{outside:?}");
    }

    #[tokio::test]
    async fn an_agent_that_doesnt_take_input_says_why() {
        let blocked = json!({"wait": {"satisfied": false, "blockedReason": "agent-approval-prompt", "exitCode": null}});
        let (_dir, orca, _) = fake_orca(vec![("terminal.wait", blocked)]).await;
        let e = orca.wait_ready("term_a", Duration::from_secs(1)).await.unwrap_err();
        assert!(e.contains("waiting on a person (agent-approval-prompt)"), "{e}");
        let exited = json!({"wait": {"satisfied": false, "exitCode": 1}});
        let (_dir, orca, _) = fake_orca(vec![("terminal.wait", exited)]).await;
        assert_eq!(
            orca.wait_ready("term_a", Duration::from_secs(1)).await.unwrap_err(),
            "the agent exited before it took input"
        );
    }

    #[tokio::test]
    async fn orca_not_running_is_its_own_kind() {
        let dir = tempfile::tempdir().unwrap();
        let orca = Orca { user_data: dir.path().to_path_buf() };
        assert!(matches!(orca.call("status.get", json!({})).await, Err(Failure::NotRunning(_))), "no runtime file");
        std::fs::write(
            dir.path().join("orca-runtime.json"),
            json!({"authToken": "t", "transports": [{"kind": "unix", "endpoint": dir.path().join("gone.sock")}]})
                .to_string(),
        )
        .unwrap();
        assert!(matches!(orca.call("status.get", json!({})).await, Err(Failure::NotRunning(_))), "a stale file");
    }
}
