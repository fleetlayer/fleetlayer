//! fleetlayer-orca: the Fleetlayer adapter for Orca, the agent IDE (https://github.com/stablyai/orca). It takes the
//! session-manager role (`docs/protocol.md` section 4): lists the agents running in Orca's terminals as sessions,
//! with the status Orca keeps for each, follows their changes, types messages in, interrupts and closes them. It talks
//! to the running Orca (the desktop app or `orca serve`) over the same local socket Orca's own CLI uses, and never
//! takes a session over: the person keeps working in Orca as before.
//!
//! A session's address is its Orca terminal handle (`term_…`).
//!
//! Config (its section of the node's config, all optional):
//! - `user_data`: Orca's profile folder, where `orca-runtime.json` is (default: Orca's own, or
//!   `$ORCA_USER_DATA_PATH`).
//! - `claude_dir`: Claude Code's directory, where its session registry is (default `CLAUDE_CONFIG_DIR` or
//!   `~/.claude`).
//! - `state_dir`: where it keeps the names of the chats it opened, `chat-names.json` (default
//!   `~/.local/state/fleetlayer/orca`).

mod orca;
mod terminal;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use fleetlayer_plugin::{Handler, Peer, answer, params};
use fleetlayer_protocol::acp::{
    self, Capabilities, Implementation, InitializeRequest, InitializeResponse, ListSessionsResponse, SessionInfo,
    SessionRef,
};
use fleetlayer_protocol::ext::{
    self, Deliver, Delivered, How, NodeMeta, OpenSession, OpenedSession, PluginMeta, PluginStatusReport, Roles,
    SessionEnded, SessionManagerRole, SessionMeta, SessionRenamed, Status, Via, meta_key, unnamed_session_id,
};
use fleetlayer_protocol::rpc::{RpcError, code};
use jiff::Timestamp;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::orca::{Agent, Failure, Orca, Snapshot};

/// How often the plugin looks at Orca: its local socket answers status reads but sends no changes. Every 2 seconds
/// while an agent works or waits on a person or something just changed, less often when all is quiet, and rarely while
/// Orca isn't running (`next_look`).
const LOOK_BUSY: Duration = Duration::from_secs(2);
const LOOK_QUIET: Duration = Duration::from_secs(5);
const LOOK_NOT_RUNNING: Duration = Duration::from_secs(15);
/// How long after a change it keeps looking every 2 seconds.
const QUIET_AFTER: Duration = Duration::from_secs(30);

/// How long a terminal this plugin opened keeps its name before it shows in Orca's list.
const OPENED_GRACE: Duration = Duration::from_secs(120);

/// How long a new session's agent has to take input before its first prompt is reported as not typed.
const READY_WITHIN: Duration = Duration::from_secs(60);
/// After its terminal is at rest, how long Orca has to see the agent in it.
const AGENT_WITHIN: Duration = Duration::from_secs(20);

/// How often it reports how it's doing, at the least (`docs/protocol.md`: at least once a minute).
const REPORT_EVERY: Duration = Duration::from_secs(50);

#[derive(Debug, Default, Deserialize)]
struct Config {
    user_data: Option<PathBuf>,
    claude_dir: Option<PathBuf>,
    state_dir: Option<PathBuf>,
}

struct Settings {
    orca: Orca,
    claude_dir: PathBuf,
    /// The names of the chats this plugin opened, by address: a chat has no pane to carry its name the way a
    /// terminal's does, so they're kept here through restarts.
    chat_names: PathBuf,
}

/// The chat names kept in `path`; none when it's missing or unreadable.
fn read_chat_names(path: &std::path::Path) -> HashMap<String, String> {
    std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Keep the chats' names among `opened` in `path`, replacing the file whole.
fn write_chat_names(path: &std::path::Path, opened: &HashMap<String, (String, tokio::time::Instant)>) {
    let names: std::collections::BTreeMap<&str, &str> = opened
        .iter()
        .filter(|(address, _)| address.starts_with(orca::CHAT))
        .map(|(address, (label, _))| (address.as_str(), label.as_str()))
        .collect();
    let write = || -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(&names)?)?;
        std::fs::rename(&tmp, path)
    };
    if let Err(e) = write() {
        tracing::warn!("keeping the chats' names in {}: {e}", path.display());
    }
}

/// Give each agent this plugin opened the name it was opened with. A chat is named by its session until Orca lists
/// it, then by its conversation, which outlasts a `/clear`.
fn name_chats(opened: &mut HashMap<String, (String, tokio::time::Instant)>, agents: &mut [Agent]) {
    for a in agents.iter_mut() {
        if let Some(chat) = &a.chat
            && a.handle != format!("{}{chat}", orca::CHAT)
            && let Some(named) = opened.remove(&format!("{}{chat}", orca::CHAT))
        {
            opened.entry(a.handle.clone()).or_insert(named);
        }
        if let Some((label, _)) = opened.get(&a.handle) {
            a.tab = label.clone();
        }
    }
}

/// Whether `before` and `after` name different chats.
fn chats_changed(
    before: &HashMap<String, (String, tokio::time::Instant)>,
    after: &HashMap<String, (String, tokio::time::Instant)>,
) -> bool {
    let chats = |m: &HashMap<String, (String, tokio::time::Instant)>| {
        m.iter()
            .filter(|(a, _)| a.starts_with(orca::CHAT))
            .map(|(a, (l, _))| (a.clone(), l.clone()))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    chats(before) != chats(after)
}

impl Settings {
    fn claude_sessions(&self) -> PathBuf {
        self.claude_dir.join("sessions")
    }
}

#[derive(Default)]
struct Plugin {
    settings: Mutex<Option<Arc<Settings>>>,
    /// Each agent terminal's handle → the agent as the last look found it.
    known: Mutex<HashMap<String, Agent>>,
    /// The tab name each terminal or chat this plugin opened was given, by address: its session keeps that name
    /// whatever title the agent gives it (the pane's or the chat's name in Orca says the same where Orca could set it).
    opened: Mutex<HashMap<String, (String, tokio::time::Instant)>>,
    watching: Mutex<bool>,
}

fn session_id(a: &Agent) -> String {
    a.session_id.clone().unwrap_or_else(|| unnamed_session_id(&a.handle))
}

fn changed_at(a: &Agent) -> Option<Timestamp> {
    a.status_since_ms.and_then(|ms| Timestamp::from_millisecond(ms).ok())
}

fn session_meta(a: &Agent) -> SessionMeta {
    SessionMeta {
        harness: Some(a.harness.clone()),
        address: Some(a.handle.clone()),
        named: Some(a.session_id.is_some()),
        workspace: Some(a.repo.clone()).filter(|r| !r.is_empty()),
        tab: Some(a.tab.clone()),
        status: Some(a.status),
        status_changed_at: changed_at(a),
        running: Some(true),
        opens_in: Some("Orca".into()),
        ..Default::default()
    }
}

fn session_info(a: &Agent) -> SessionInfo {
    SessionInfo {
        session_id: session_id(a),
        cwd: Some(a.cwd.clone()).filter(|c| !c.is_empty()),
        title: Some(a.tab.clone()),
        updated_at: Some(Timestamp::now()),
        meta: Some(ext::meta_with(meta_key::SESSION, &session_meta(a))),
    }
}

fn failure(e: Failure) -> RpcError {
    match e {
        Failure::NotRunning(m) | Failure::NotHere(m) => RpcError::not_here(m),
        Failure::Other(m) => RpcError::refused(m),
        // The text is in the agent's input box: the node mustn't send it again.
        Failure::Pasted(m) => RpcError { data: Some(json!({"mayHaveArrived": true})), ..RpcError::refused(m) },
    }
}

fn not_running(session_id: &str) -> RpcError {
    RpcError::not_here(format!("session {session_id} isn't running in Orca on this machine"))
}

impl Plugin {
    async fn settings(&self) -> Result<Arc<Settings>, RpcError> {
        self.settings.lock().await.clone().ok_or_else(|| RpcError::refused("initialize first"))
    }

    /// A fresh look at Orca, remembered. Orca not running is no sessions, not an error.
    async fn look(&self) -> Result<Snapshot, Failure> {
        let s = self.settings().await.map_err(|e| Failure::Other(e.message))?;
        let mut snap = match s.orca.snapshot(&s.claude_sessions()).await {
            Ok(snap) => snap,
            Err(Failure::NotRunning(_)) => Snapshot::default(),
            Err(e) => return Err(e),
        };
        if !snap.running {
            // Orca closed or restarting: what the plugin knew stays, so its terminals come back under the same names.
            return Ok(snap);
        }
        {
            let mut opened = self.opened.lock().await;
            let before = opened.clone();
            name_chats(&mut opened, &mut snap.agents);
            // A terminal or chat opened a moment ago may not be in a list Orca read before it existed.
            opened.retain(|handle, (_, at)| {
                snap.terminals.contains(handle)
                    || snap.agents.iter().any(|a| a.chat.is_some() && &a.handle == handle)
                    || at.elapsed() < OPENED_GRACE
            });
            if chats_changed(&before, &opened) {
                write_chat_names(&s.chat_names, &opened);
            }
        }
        let mut known = self.known.lock().await;
        // A session keeps the name it had when its registration can't be read this time.
        for a in &mut snap.agents {
            if a.session_id.is_none()
                && let Some(old) = known.get(&a.handle)
            {
                a.session_id = old.session_id.clone();
            }
        }
        *known = snap.agents.iter().map(|a| (a.handle.clone(), a.clone())).collect();
        Ok(snap)
    }

    /// The terminal handle a Fleetlayer session ID names (Claude Code's ID, or `@<handle>`), looking again when the
    /// last look doesn't have it.
    async fn locate(&self, session_id: &str) -> Result<Agent, RpcError> {
        let find = |known: &HashMap<String, Agent>| {
            known
                .values()
                .find(|a| {
                    a.session_id.as_deref() == Some(session_id) || session_id.strip_prefix('@') == Some(&a.handle)
                })
                .cloned()
        };
        if let Some(a) = find(&*self.known.lock().await) {
            return Ok(a);
        }
        self.look().await.map_err(failure)?;
        find(&*self.known.lock().await).ok_or_else(|| not_running(session_id))
    }

    async fn by_handle(&self, handle: &str) -> Result<Agent, RpcError> {
        if let Some(a) = self.known.lock().await.get(handle) {
            return Ok(a.clone());
        }
        self.look().await.map_err(failure)?;
        self.known.lock().await.get(handle).cloned().ok_or_else(|| not_running(&unnamed_session_id(handle)))
    }

    /// Wait until Orca lists an agent in `handle`, up to `AGENT_WITHIN`.
    async fn wait_for_agent(&self, handle: &str) -> Result<(), String> {
        let start = tokio::time::Instant::now();
        loop {
            if let Ok(snap) = self.look().await
                && snap.agents.iter().any(|a| a.handle == handle)
            {
                return Ok(());
            }
            if start.elapsed() > AGENT_WITHIN {
                return Err(format!(
                    "Orca didn't see an agent start in the new terminal within {} s",
                    AGENT_WITHIN.as_secs()
                ));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// The chat Orca opened as `session`, once it lists it (up to [`AGENT_WITHIN`]).
    async fn wait_for_chat(&self, session: &str) -> Option<Agent> {
        let start = tokio::time::Instant::now();
        loop {
            if let Ok(snap) = self.look().await
                && let Some(a) = snap.agents.into_iter().find(|a| a.chat.as_deref() == Some(session))
            {
                return Some(a);
            }
            if start.elapsed() > AGENT_WITHIN {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    async fn ensure_watching(self: &Arc<Self>, peer: &Peer) {
        let mut started = self.watching.lock().await;
        if !*started {
            *started = true;
            tokio::spawn(watch(self.clone(), peer.clone()));
        }
    }
}

/// The handler is an `Arc<Plugin>` so the watch task can share the plugin's state.
struct Shared(Arc<Plugin>);

#[async_trait]
impl Handler for Shared {
    async fn request(&self, peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
        let plugin = &self.0;
        match method {
            acp::method::INITIALIZE => {
                let req: InitializeRequest = params(p)?;
                let node: NodeMeta = ext::get_meta(req.client_capabilities.meta.as_ref(), meta_key::NODE)
                    .map_err(RpcError::invalid_params)?
                    .ok_or_else(|| RpcError::refused("fleetlayer-orca runs under a Fleetlayer node"))?;
                let config: Config = serde_json::from_value(node.config.clone()).unwrap_or_default();
                let home = PathBuf::from(&node.home);
                let settings = Settings {
                    orca: Orca {
                        user_data: config
                            .user_data
                            .map(|d| orca::expand_home(&home, d))
                            .unwrap_or_else(|| orca::user_data(&home)),
                    },
                    claude_dir: config
                        .claude_dir
                        .map(|d| orca::expand_home(&home, d))
                        .unwrap_or_else(|| orca::claude_dir(&home)),
                    chat_names: config
                        .state_dir
                        .map(|d| orca::expand_home(&home, d))
                        .unwrap_or_else(|| home.join(".local/state/fleetlayer/orca"))
                        .join("chat-names.json"),
                };
                // The chats opened before a restart keep their names: one closed meanwhile is dropped at the first look
                // after the grace a new one gets.
                let now = tokio::time::Instant::now();
                plugin.opened.lock().await.extend(
                    read_chat_names(&settings.chat_names)
                        .into_iter()
                        .filter(|(address, _)| address.starts_with(orca::CHAT))
                        .map(|(address, label)| (address, (label, now))),
                );
                *plugin.settings.lock().await = Some(Arc::new(settings));
                let role = SessionManagerRole {
                    open: true,
                    close: true,
                    interrupt: true,
                    deliver: true,
                    events: true,
                    terminal: true,
                    chat: true,
                    keys: false,
                    own_messages: vec![],
                    groups: false,
                    harnesses: vec![],
                    // Not yet: Orca names its own terminals (sc-12754).
                    rename: false,
                };
                let meta = PluginMeta::new(Roles { session_manager: Some(role), ..Default::default() });
                plugin.ensure_watching(peer).await;
                answer(&InitializeResponse {
                    protocol_version: fleetlayer_protocol::ACP_PROTOCOL,
                    agent_capabilities: Capabilities {
                        meta: Some(ext::meta_with(meta_key::PLUGIN, &meta)),
                        ..Default::default()
                    },
                    agent_info: Some(Implementation {
                        name: "fleetlayer-orca".into(),
                        title: Some("Orca".into()),
                        version: env!("CARGO_PKG_VERSION").into(),
                    }),
                    auth_methods: vec![],
                })
            }
            ext::method::PING => Ok(json!({})),
            ext::method::TERMINAL_COMMAND => {
                let r: ext::TerminalCommandRequest = params(p)?;
                let s = plugin.settings().await?;
                let a = plugin.locate(&r.session_id).await?;
                if a.chat.is_some() {
                    return Err(RpcError::refused(
                        "a chat in Orca's chat panel has no terminal to attach to: read it with `fleetlayer transcript`, or open it in Orca",
                    ));
                }
                answer(&terminal::command(&s.orca, &a.handle, r.mode))
            }
            acp::method::SESSION_LIST => {
                let snap = plugin.look().await.map_err(failure)?;
                answer(&ListSessionsResponse {
                    sessions: snap.agents.iter().map(session_info).collect(),
                    next_cursor: None,
                })
            }
            acp::method::SESSION_CLOSE => {
                let r: SessionRef = params(p)?;
                let s = plugin.settings().await?;
                let a = plugin.locate(&r.session_id).await?;
                s.orca.close_agent(&a).await.map_err(failure)?;
                Ok(json!({}))
            }
            ext::method::SESSION_OPEN => {
                let open: OpenSession = params(p)?;
                let s = plugin.settings().await?;
                if !open.cwd.starts_with('/') {
                    return Err(RpcError::refused(format!("{} isn't an absolute directory", open.cwd)));
                }
                if open.surface.as_deref() == Some("chat") {
                    let options = orca::chat_options(&open.args).map_err(RpcError::refused)?;
                    let chat = s
                        .orca
                        .open_chat(&open.label, &open.cwd, open.prompt.as_deref(), &options)
                        .await
                        .map_err(failure)?;
                    // Named before Orca lists it, by its session; the first look moves the name to its conversation.
                    if !open.label.is_empty() {
                        let mut opened = plugin.opened.lock().await;
                        opened
                            .insert(format!("{}{chat}", orca::CHAT), (open.label.clone(), tokio::time::Instant::now()));
                        write_chat_names(&s.chat_names, &opened);
                    }
                    // Listed by its conversation once Orca shows it: its address is the row's, its ID Claude Code's.
                    let found = plugin.wait_for_chat(&chat).await;
                    let (address, session_id) = match found {
                        Some(a) => (a.handle, a.session_id),
                        None => (format!("{}{chat}", orca::CHAT), None),
                    };
                    return answer(&OpenedSession { address, session_id, prompt_error: None });
                }
                let handle =
                    s.orca.open(&open.label, &open.cwd, &open.harness, &open.args, &open.env).await.map_err(failure)?;
                plugin.opened.lock().await.insert(handle.clone(), (open.label.clone(), tokio::time::Instant::now()));
                let ready = match s.orca.wait_ready(&handle, READY_WITHIN).await {
                    // The shell can be at rest before the agent starts: wait for Orca to see the agent too.
                    Ok(()) => plugin.wait_for_agent(&handle).await,
                    Err(e) => Err(e),
                };
                // The session is up either way: a first prompt that doesn't go in is reported, not a failed open.
                let prompt_error = match (&open.prompt, ready) {
                    (None, _) => None,
                    (Some(_), Err(e)) => Some(e),
                    (Some(text), Ok(())) => {
                        s.orca.type_message(&handle, text).await.err().map(|e| e.message().to_string())
                    }
                };
                let session_id = match plugin.look().await {
                    Ok(snap) => snap.agents.into_iter().find(|a| a.handle == handle).and_then(|a| a.session_id),
                    Err(_) => None,
                };
                answer(&OpenedSession { address: handle, session_id, prompt_error })
            }
            ext::method::SESSION_DELIVER => {
                let d: Deliver = params(p)?;
                let s = plugin.settings().await?;
                // A fresh look: a message typed into a permission prompt would answer it.
                plugin.look().await.map_err(failure)?;
                let a = plugin.by_handle(&d.address).await?;
                // A chat queues a message behind a prompt: only a terminal would have it typed into one.
                if a.status == Status::Blocked && a.chat.is_none() {
                    return Err(RpcError::new(
                        code::BUSY,
                        "it's waiting on a person (a permission prompt or a question)",
                    ));
                }
                s.orca.message(&a, &d.text).await.map_err(failure)?;
                answer(&Delivered { via: Via::Typed })
            }
            _ => Err(RpcError::method_not_found(method)),
        }
    }

    async fn notification(&self, _peer: &Peer, method: &str, p: Value) {
        if method == acp::method::SESSION_CANCEL {
            let Ok(r) = serde_json::from_value::<SessionRef>(p) else { return };
            let plugin = &self.0;
            let (Ok(s), Ok(a)) = (plugin.settings().await, plugin.locate(&r.session_id).await) else { return };
            if let Err(e) = s.orca.stop(&a).await {
                tracing::warn!("interrupting {}: {}", r.session_id, e.message());
            }
        }
    }
}

// ---------------------------------------------------------------- watching

/// What changed between two looks, as the notifications the node hears.
#[derive(Debug, Default, PartialEq)]
struct Changes {
    /// Sessions whose status changed: (session ID, the agent now).
    updated: Vec<(String, Agent)>,
    /// A known terminal's session ID changed (Claude Code's registration found, or a new conversation in it).
    renamed: Vec<(String, String)>,
    /// Sessions that ended, and how: their terminal closed, or the agent exited and left its terminal.
    ended: Vec<(String, How)>,
    /// Sessions came, went or changed name: the node should list them again.
    relist: bool,
}

fn diff(before: &HashMap<String, Agent>, now: &[Agent], terminals: &[String]) -> Changes {
    let mut c = Changes::default();
    for a in now {
        match before.get(&a.handle) {
            None => c.relist = true,
            Some(old) => {
                if session_id(old) != session_id(a) && a.session_id.is_some() {
                    c.renamed.push((session_id(old), session_id(a)));
                }
                if old.tab != a.tab || old.harness != a.harness {
                    c.relist = true;
                }
                if old.status != a.status {
                    c.updated.push((session_id(a), a.clone()));
                }
            }
        }
    }
    for (handle, old) in before {
        if !now.iter().any(|a| &a.handle == handle) {
            let how = if terminals.contains(handle) {
                How::AgentExited { final_status: Some(old.status), terminal_closed: false }
            } else {
                How::TabClosed
            };
            c.ended.push((session_id(old), how));
            c.relist = true;
        }
    }
    c.ended.sort_by(|a, b| a.0.cmp(&b.0));
    c
}

/// Look at Orca every couple of seconds for as long as the plugin runs, telling the node what changed, and report
/// how the plugin is doing. The first look tells the node too: its own first read of the list may have come before
/// Orca answered, and with the plugin sending events the node reads it again only when told (sc-12206: an Orca chat
/// was missing from the fleet for hours after a plugin restart, until another session started).
async fn watch(plugin: Arc<Plugin>, peer: Peer) {
    let mut last_report: Option<(PluginStatusReport, tokio::time::Instant)> = None;
    let mut last_change = tokio::time::Instant::now();
    // What this loop last saw, its own: a look a request makes in between doesn't hide a change from it.
    let mut before: HashMap<String, Agent> = HashMap::new();
    let mut was_running = false;
    while !peer.is_closed() {
        let looked = plugin.look().await;
        if let Ok(snap) = &looked
            && snap.running != was_running
        {
            // Orca closed or came back: the node lists again (nothing ended: its terminals may outlive a restart).
            was_running = snap.running;
            peer.notify(ext::method::SESSIONS_CHANGED, &json!({}));
            last_change = tokio::time::Instant::now();
        }
        if let Some(snap) = looked.as_ref().ok().filter(|s| s.running) {
            let c = diff(&before, &snap.agents, &snap.terminals);
            before = snap.agents.iter().map(|a| (a.handle.clone(), a.clone())).collect();
            for (from, to) in &c.renamed {
                peer.notify(ext::method::SESSION_RENAMED, &SessionRenamed { from: from.clone(), to: to.clone() });
            }
            for (sid, a) in &c.updated {
                update(&peer, sid, session_meta(a));
            }
            for (sid, how) in &c.ended {
                let ended = SessionEnded { session_id: sid.clone(), at: Timestamp::now(), how: how.clone() };
                peer.notify(ext::method::SESSION_ENDED, &ended);
            }
            if c.relist {
                peer.notify(ext::method::SESSIONS_CHANGED, &json!({}));
            }
            if c != Changes::default() {
                last_change = tokio::time::Instant::now();
            }
        }
        let report = health(&plugin, &looked).await;
        let due = match &last_report {
            None => true,
            Some((r, at)) => r.problem != report.problem || r.detail != report.detail || at.elapsed() >= REPORT_EVERY,
        };
        if due {
            peer.notify(ext::method::PLUGIN_STATUS, &report);
            last_report = Some((report, tokio::time::Instant::now()));
        }
        tokio::time::sleep(next_look(&looked, last_change.elapsed())).await;
    }
}

/// How long to wait before the next look (`LOOK_BUSY`).
fn next_look(looked: &Result<Snapshot, Failure>, since_change: Duration) -> Duration {
    match looked {
        Ok(snap) if !snap.running => LOOK_NOT_RUNNING,
        Ok(snap)
            if since_change < QUIET_AFTER
                || snap.agents.iter().any(|a| matches!(a.status, Status::Working | Status::Blocked)) =>
        {
            LOOK_BUSY
        }
        Ok(_) => LOOK_QUIET,
        Err(_) => LOOK_QUIET,
    }
}

/// How the plugin is doing. Orca not running isn't a problem (a laptop's Orca is often closed); a running Orca the
/// plugin can't read is.
async fn health(plugin: &Plugin, looked: &Result<Snapshot, Failure>) -> PluginStatusReport {
    let Ok(s) = plugin.settings().await else {
        return PluginStatusReport { problem: None, detail: json!({}) };
    };
    let hook = std::fs::read(s.claude_dir.join("settings.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .is_some_and(|v| orca::orca_permission_hook(&v));
    match looked {
        Ok(snap) => PluginStatusReport {
            problem: None,
            detail: json!({
                "orca": if snap.running { "running" } else { "not running" },
                "agents": snap.agents.len(),
                "omittedHosts": snap.omitted_hosts,
                "orcaPermissionRequestHook": hook,
            }),
        },
        Err(e) => PluginStatusReport {
            problem: Some(format!("can't read Orca's sessions: {}", e.message())),
            detail: json!({"orca": "running", "orcaPermissionRequestHook": hook}),
        },
    }
}

fn update(peer: &Peer, session_id: &str, meta: SessionMeta) {
    fleetlayer_plugin::session_updated(peer, session_id, &meta, None);
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_env_filter(tracing_subscriber::EnvFilter::from_env("FLEETLAYER_LOG"))
        .init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("terminal") {
        let Some(a) = terminal::parse_args(&args[1..]) else {
            eprintln!("usage: fleetlayer-orca terminal <observe|input|control> <term_handle> <orca user data folder>");
            std::process::exit(2);
        };
        if let Err(e) = terminal::run(a).await {
            eprintln!("fleetlayer-orca terminal: {e}");
            std::process::exit(1);
        }
        return;
    }
    fleetlayer_plugin::serve_stdio(Arc::new(Shared(Arc::new(Plugin::default())))).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(handle: &str, tab: &str, status: Status, session: Option<&str>) -> Agent {
        Agent {
            handle: handle.into(),
            chat: None,
            pane_key: format!("{handle}:leaf"),
            worktree: "fix-login".into(),
            repo: "app".into(),
            cwd: "/src/app".into(),
            tab: tab.into(),
            harness: "claude".into(),
            status,
            status_since_ms: Some(1_765_190_000_000),
            session_id: session.map(Into::into),
            host: Some("local".into()),
        }
    }

    #[test]
    fn a_chat_keeps_the_name_it_was_opened_with_through_restarts() {
        let now = tokio::time::Instant::now();
        // Opened as session s1: Orca lists it by its conversation c1, under the title it gave the chat.
        let mut opened: HashMap<String, (String, tokio::time::Instant)> = [
            ("orca_session_id:s1".to_string(), ("orca chat check".to_string(), now)),
            ("term_a".to_string(), ("review".to_string(), now)),
        ]
        .into();
        let mut chat = agent("orca_session_id:c1", "main/Message from fleetlayer orca…", Status::Done, None);
        chat.chat = Some("s1".into());
        let mut other = agent("orca_session_id:c2", "main/Fix login", Status::Done, None);
        other.chat = Some("s2".into());
        let mut agents = vec![chat, other, agent("term_a", "main/✳ Review", Status::Working, None)];
        name_chats(&mut opened, &mut agents);
        let tabs: Vec<&str> = agents.iter().map(|a| a.tab.as_str()).collect();
        assert_eq!(
            tabs,
            ["orca chat check", "main/Fix login", "review"],
            "a chat someone else opened keeps Orca's name"
        );
        assert!(opened.contains_key("orca_session_id:c1") && !opened.contains_key("orca_session_id:s1"), "{opened:?}");

        // Kept on disk, chats only (a terminal's pane carries its own name), and read back after a restart.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("orca/chat-names.json");
        write_chat_names(&file, &opened);
        let back = read_chat_names(&file);
        assert_eq!(back, [("orca_session_id:c1".to_string(), "orca chat check".to_string())].into());
        assert!(read_chat_names(&dir.path().join("missing.json")).is_empty());

        let mut fewer = opened.clone();
        fewer.remove("term_a");
        assert!(!chats_changed(&opened, &fewer), "a terminal leaving doesn't rewrite the chats' names");
        fewer.remove("orca_session_id:c1");
        assert!(chats_changed(&opened, &fewer));
    }

    #[test]
    fn an_unnamed_agent_is_addressed_by_its_terminal() {
        let a = agent("term_a", "fix-login", Status::Working, None);
        assert_eq!(session_id(&a), unnamed_session_id("term_a"));
        let info = session_info(&a);
        let meta: SessionMeta = ext::get_meta(info.meta.as_ref(), meta_key::SESSION).unwrap().unwrap();
        assert_eq!(meta.address.as_deref(), Some("term_a"));
        assert_eq!(meta.tab.as_deref(), Some("fix-login"));
        assert_eq!(meta.opens_in.as_deref(), Some("Orca"));
        assert_eq!(meta.named, Some(false));
        assert_eq!(meta.status_changed_at, Timestamp::from_millisecond(1_765_190_000_000).ok(), "Orca's own clock");
    }

    #[test]
    fn a_named_session_never_goes_back_to_its_terminal() {
        let before: HashMap<String, Agent> =
            [("term_a".to_string(), agent("term_a", "x", Status::Working, Some("s-a")))].into();
        let c = diff(&before, &[agent("term_a", "x", Status::Working, None)], &["term_a".to_string()]);
        assert!(c.renamed.is_empty(), "a registration that couldn't be read this time renames nothing: {c:?}");
        let c = diff(&before, &[agent("term_a", "x", Status::Working, Some("s-b"))], &["term_a".to_string()]);
        assert_eq!(c.renamed, [("s-a".to_string(), "s-b".to_string())], "a new conversation in the same terminal");
    }

    #[test]
    fn a_paste_orca_held_back_may_have_arrived() {
        let e = failure(Failure::Pasted("held".into()));
        assert_eq!(e.data, Some(json!({"mayHaveArrived": true})), "so the node doesn't send it again");
        assert!(failure(Failure::Other("no".into())).data.is_none());
    }

    #[test]
    fn it_looks_often_only_while_something_happens() {
        let snap = |agents: Vec<Agent>, running| Ok(Snapshot { agents, running, ..Default::default() });
        let quiet = Duration::from_secs(60);
        assert_eq!(next_look(&snap(vec![], false), quiet), LOOK_NOT_RUNNING);
        assert_eq!(next_look(&snap(vec![agent("t", "x", Status::Done, None)], true), quiet), LOOK_QUIET);
        assert_eq!(
            next_look(&snap(vec![agent("t", "x", Status::Done, None)], true), Duration::from_secs(3)),
            LOOK_BUSY
        );
        assert_eq!(next_look(&snap(vec![agent("t", "x", Status::Working, None)], true), quiet), LOOK_BUSY);
        assert_eq!(next_look(&snap(vec![agent("t", "x", Status::Blocked, None)], true), quiet), LOOK_BUSY);
    }

    #[test]
    fn looks_turn_into_the_notifications_the_node_hears() {
        let before: HashMap<String, Agent> = [
            ("term_a".to_string(), agent("term_a", "fix-login", Status::Working, None)),
            ("term_b".to_string(), agent("term_b", "docs", Status::Done, Some("s-b"))),
        ]
        .into();
        let now = vec![
            agent("term_a", "fix-login", Status::Blocked, Some("s-a")),
            agent("term_c", "new", Status::Unknown, None),
        ];
        let c = diff(&before, &now, &["term_a".to_string(), "term_c".to_string()]);
        assert_eq!(c.renamed, [(unnamed_session_id("term_a"), "s-a".to_string())], "its registration was found");
        assert_eq!(c.updated.len(), 1);
        assert_eq!(c.updated[0].0, "s-a");
        assert_eq!(c.ended, [("s-b".to_string(), How::TabClosed)], "its terminal closed");
        assert!(c.relist, "one came, one went");
        let quiet = diff(&now.iter().map(|a| (a.handle.clone(), a.clone())).collect(), &now, &[]);
        assert_eq!(quiet, Changes::default(), "nothing changed, nothing said");
        let exited = diff(&before, &[], &["term_b".to_string()]);
        assert!(
            exited.ended.contains(&(
                "s-b".to_string(),
                How::AgentExited { final_status: Some(Status::Done), terminal_closed: false }
            )),
            "the agent quit, its terminal stayed: {:?}",
            exited.ended
        );
    }
}
