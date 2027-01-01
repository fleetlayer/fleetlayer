//! fleetlayer-rex: the Fleetlayer adapter for Rex, Superlogical's terminal and session manager
//! (https://www.superlogical.com/rex/docs). It takes the session-manager role (`docs/protocol.md` section 4): lists
//! the agents running in Rex terminals as sessions, with their status from program status reports (OSC 7501),
//! streams changes from `rex events`, opens and closes sessions, interrupts and types messages in, and streams
//! terminals for `fleetlayer attach`. It uses only Rex's public command line and server API, and never takes a
//! session over: the person keeps using Rex's apps as before.
//!
//! A session's address is its terminal block's ID (`block:<uuid>`).
//!
//! Config (its section of the node's config, all optional):
//! - `program`: the rex binary (default `rex`).
//! - `server`: the Rex server to use, as `rex -S` takes it (default: this user's own server).
//! - `claude_dir`: Claude Code's directory, where its session registry is (default `CLAUDE_CONFIG_DIR` or
//!   `~/.claude`).

mod rex;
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
    self, How, NodeMeta, OpenSession, OpenedSession, PluginMeta, Roles, SessionEnded, SessionManagerRole, SessionMeta,
    SessionRenamed, Status, meta_key, unnamed_session_id,
};
use fleetlayer_protocol::rpc::{RpcError, code};
use jiff::Timestamp;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::rex::{Agent, Event, Failure, Rex};

#[derive(Debug, Default, Deserialize)]
struct Config {
    program: Option<String>,
    server: Option<String>,
    claude_dir: Option<PathBuf>,
}

struct Settings {
    rex: Rex,
    claude_sessions: PathBuf,
}

/// What the plugin last knew about a terminal that runs an agent.
#[derive(Debug, Clone)]
struct Known {
    session: String,
    session_id: String,
    harness: String,
    status: Status,
    /// The title the agent gave its terminal, as the last list read it: a new one may rename the tab.
    title: Option<String>,
}

#[derive(Default)]
struct Plugin {
    settings: Mutex<Option<Arc<Settings>>>,
    /// Each agent terminal's block ID → what the node knows it by.
    blocks: Mutex<HashMap<String, Known>>,
    events_started: Mutex<bool>,
    /// Whether Rex was open at the last snapshot (None before the first), told to [`report_status`] when it changes.
    rex_open: Mutex<Option<bool>>,
    rex_changed: tokio::sync::Notify,
}

fn session_id(a: &Agent) -> String {
    a.session_id.clone().unwrap_or_else(|| unnamed_session_id(&a.block))
}

/// When each block's agent last changed status, as this plugin saw it: a list reports that time, not the time of the
/// list (a status change time of now on every list made a stale prompt look answered, and a person's message look
/// written before the session moved on).
static CHANGED: std::sync::Mutex<std::collections::BTreeMap<String, (Status, Timestamp)>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// The time `block`'s agent took on `status`: now, the first time it's seen with it.
fn changed_at(block: &str, status: Status) -> Timestamp {
    let mut seen = CHANGED.lock().unwrap_or_else(|e| e.into_inner());
    match seen.get(block) {
        Some((s, at)) if *s == status => *at,
        _ => {
            let now = Timestamp::now();
            seen.insert(block.to_string(), (status, now));
            now
        }
    }
}

fn session_info(a: &Agent) -> SessionInfo {
    let meta = SessionMeta {
        harness: Some(a.harness.clone()),
        address: Some(a.block.clone()),
        named: Some(a.session_id.is_some()),
        workspace: a.session_label.clone(),
        tab: a.tab.clone(),
        status: Some(a.status),
        status_changed_at: Some(changed_at(&a.block, a.status)),
        running: Some(true),
        human_attached: a.human_attached,
        opens_in: Some("Rex".into()),
        ..Default::default()
    };
    SessionInfo {
        session_id: session_id(a),
        cwd: a.cwd.clone(),
        title: a.tab.clone(),
        updated_at: Some(Timestamp::now()),
        meta: Some(ext::meta_with(meta_key::SESSION, &meta)),
    }
}

fn failure(e: Failure) -> RpcError {
    match e {
        Failure::NotHere(m) => RpcError::not_here(m),
        Failure::NoServer(m) => RpcError::not_here(format!("Rex isn't open on this machine: {m}")),
        Failure::Other(m) => RpcError::refused(m),
    }
}

fn not_running(session_id: &str) -> RpcError {
    RpcError::not_here(format!("session {session_id} isn't running in Rex on this machine"))
}

impl Plugin {
    async fn settings(&self) -> Result<Arc<Settings>, RpcError> {
        self.settings.lock().await.clone().ok_or_else(|| RpcError::refused("initialize first"))
    }

    /// Every agent in Rex, or none while Rex is closed: a person quitting Rex.app (with the plugin's autostart off) isn't
    /// a failing plugin, so the node stays healthy (sc-11780). While it's closed, `rex events` exits at once, so the
    /// events loop has the node list again every backoff (at most 30 s): one cheap call, and how Rex opening is noticed.
    /// Rex on another machine (`server:`) is a service there: its server missing still fails the list, so the node
    /// keeps its sessions as last known instead of reading them as ended.
    async fn snapshot(&self) -> Result<Vec<Agent>, RpcError> {
        let s = self.settings().await?;
        let agents = match s.rex.snapshot(&s.claude_sessions).await {
            Ok(a) => {
                self.rex_is(true, "").await;
                a
            }
            Err(Failure::NoServer(m)) => {
                self.rex_is(false, &m).await;
                if s.rex.server.is_some() {
                    return Err(failure(Failure::NoServer(m)));
                }
                vec![]
            }
            Err(e) => return Err(failure(e)),
        };
        let mut blocks = self.blocks.lock().await;
        blocks.clear();
        for a in &agents {
            blocks.insert(
                a.block.clone(),
                Known {
                    session: a.session.clone(),
                    session_id: session_id(a),
                    harness: a.harness.clone(),
                    status: a.status,
                    title: a.title.clone(),
                },
            );
        }
        Ok(agents)
    }

    /// The Rex session and block a Fleetlayer session ID names (`@<block>` or a named session), taking a fresh
    /// snapshot when the last one doesn't have it.
    async fn locate(&self, session_id: &str) -> Result<(String, String), RpcError> {
        let find = |blocks: &HashMap<String, Known>| {
            blocks
                .iter()
                .find(|(b, k)| k.session_id == session_id || session_id.strip_prefix('@') == Some(b.as_str()))
                .map(|(b, k)| (k.session.clone(), b.clone()))
        };
        if let Some(found) = find(&*self.blocks.lock().await) {
            return Ok(found);
        }
        self.snapshot().await?;
        find(&*self.blocks.lock().await).ok_or_else(|| not_running(session_id))
    }

    async fn ensure_events(self: &Arc<Self>, peer: &Peer) {
        let mut started = self.events_started.lock().await;
        if !*started {
            *started = true;
            tokio::spawn(events(self.clone(), peer.clone()));
            tokio::spawn(report_status(self.clone(), peer.clone()));
        }
    }

    /// Rex is open, or closed (`why`: Rex's own words), as a snapshot just found: logged and reported when it changes.
    async fn rex_is(&self, open: bool, why: &str) {
        let mut now = self.rex_open.lock().await;
        if *now == Some(open) {
            return;
        }
        match (open, now.is_some()) {
            (true, true) => tracing::info!("Rex is open again"),
            (false, _) => tracing::info!("Rex isn't open, so it has no sessions to list: {why}"),
            (true, false) => {}
        }
        *now = Some(open);
        self.rex_changed.notify_waiters();
    }
}

/// What the plugin's status says while Rex is closed.
const CLOSED_NOTE: &str = "Rex isn't open; its sessions will be listed when it opens";

/// Say whether Rex is open (`_fleetlayer.dev/plugin/status`) when that changes, and at least once a minute while the
/// plugin runs, so the node doesn't take its quiet for a stuck plugin. Closed Rex is a note, not a problem: its person
/// quit the app (sc-11780). Rex on another machine (`server:`) runs as a service there, so its server missing is a
/// problem.
async fn report_status(plugin: Arc<Plugin>, peer: Peer) {
    while !peer.is_closed() {
        let open = *plugin.rex_open.lock().await;
        if let (Some(open), Ok(settings)) = (open, plugin.settings().await) {
            peer.notify(ext::method::PLUGIN_STATUS, &status_report(open, settings.rex.server.as_deref()));
        }
        let _ = tokio::time::timeout(Duration::from_secs(50), plugin.rex_changed.notified()).await;
    }
}

fn status_report(open: bool, server: Option<&str>) -> ext::PluginStatusReport {
    if open {
        return ext::PluginStatusReport { problem: None, detail: json!({"rex": "open"}) };
    }
    match server {
        Some(s) => ext::PluginStatusReport {
            problem: Some(format!("the Rex server at {s} isn't running")),
            detail: json!({"rex": "stopped"}),
        },
        None => ext::PluginStatusReport { problem: None, detail: json!({"rex": "closed", "note": CLOSED_NOTE}) },
    }
}

/// The node runs this plugin's own program as the terminal helper (`terminal.rs`).
fn terminal_command(
    rex: &Rex,
    session: &str,
    block: &str,
    mode: ext::TerminalMode,
    cols: u16,
    rows: u16,
) -> ext::TerminalCommand {
    let helper = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "fleetlayer-rex".into());
    let mode = match mode {
        ext::TerminalMode::Observe => "observe",
        // Input types keys and pastes without resizing the block; control also types raw input and resizes.
        ext::TerminalMode::Input => "input",
        ext::TerminalMode::Control => "control",
    };
    let mut args: Vec<String> = vec![
        "terminal".into(),
        mode.into(),
        session.into(),
        block.into(),
        cols.max(20).to_string(),
        rows.max(5).to_string(),
        rex.program.clone(),
    ];
    args.extend(rex.server.clone());
    ext::TerminalCommand { command: helper, args, ..Default::default() }
}

/// Wait until a new agent takes input: its status says it's at rest, or (for an agent that doesn't report a status)
/// a few seconds have passed since Claude Code registered it. Up to a minute.
async fn wait_ready(s: &Settings, session: &str, block: &str, harness: &str) -> Result<Option<String>, String> {
    let start = tokio::time::Instant::now();
    let mut registered_at = None;
    while start.elapsed() < Duration::from_secs(60) {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let sid =
            if harness == "claude" { s.rex.claude_session_of(session, block, &s.claude_sessions).await } else { None };
        if sid.is_some() && registered_at.is_none() {
            registered_at = Some(tokio::time::Instant::now());
        }
        match s.rex.status_of(session, block).await {
            Ok(Status::Idle | Status::Done) => return Ok(sid),
            Ok(Status::Unknown) if registered_at.is_some_and(|t| t.elapsed() > Duration::from_secs(3)) => {
                return Ok(sid);
            }
            Ok(_) => {}
            Err(Failure::NotHere(_)) => return Err(format!("{harness} exited before it took input")),
            Err(Failure::NoServer(m)) => return Err(format!("Rex closed before {harness} took input: {m}")),
            Err(Failure::Other(m)) => tracing::debug!("waiting for {harness}: {m}"),
        }
    }
    Err(format!("{harness} didn't take input within a minute"))
}

/// The handler is an `Arc<Plugin>` so the events task can share the plugin's state.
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
                    .ok_or_else(|| RpcError::refused("fleetlayer-rex runs under a Fleetlayer node"))?;
                let config: Config = serde_json::from_value(node.config.clone()).unwrap_or_default();
                let home = PathBuf::from(&node.home);
                let settings = Settings {
                    rex: Rex { program: config.program.unwrap_or_else(|| "rex".into()), server: config.server },
                    claude_sessions: config
                        .claude_dir
                        .map(|d| rex::expand_home(&home, d))
                        .unwrap_or_else(|| rex::claude_dir(&home))
                        .join("sessions"),
                };
                *plugin.settings.lock().await = Some(Arc::new(settings));
                let role = SessionManagerRole {
                    open: true,
                    close: true,
                    interrupt: true,
                    deliver: true,
                    events: true,
                    terminal: true,
                    chat: false,
                    keys: true,
                    own_messages: vec![],
                    groups: false,
                    // It runs a harness's name as a program: it launches only what a harness plugin offers.
                    harnesses: vec![],
                    // Not yet (sc-12754).
                    rename: false,
                };
                let meta = PluginMeta::new(Roles { session_manager: Some(role), ..Default::default() });
                answer(&InitializeResponse {
                    protocol_version: fleetlayer_protocol::ACP_PROTOCOL,
                    agent_capabilities: Capabilities {
                        meta: Some(ext::meta_with(meta_key::PLUGIN, &meta)),
                        ..Default::default()
                    },
                    agent_info: Some(Implementation {
                        name: "fleetlayer-rex".into(),
                        title: Some("Rex".into()),
                        version: env!("CARGO_PKG_VERSION").into(),
                    }),
                    auth_methods: vec![],
                })
            }
            ext::method::PING => Ok(json!({})),
            ext::method::TERMINAL_COMMAND => {
                let r: ext::TerminalCommandRequest = params(p)?;
                let s = plugin.settings().await?;
                let (session, block) = plugin.locate(&r.session_id).await?;
                answer(&terminal_command(&s.rex, &session, &block, r.mode, r.cols, r.rows))
            }
            acp::method::SESSION_LIST => {
                let agents = plugin.snapshot().await?;
                plugin.ensure_events(peer).await;
                answer(&ListSessionsResponse { sessions: agents.iter().map(session_info).collect(), next_cursor: None })
            }
            acp::method::SESSION_CLOSE => {
                let r: SessionRef = params(p)?;
                let s = plugin.settings().await?;
                let (session, block) = plugin.locate(&r.session_id).await?;
                s.rex.close(&session, &block).await.map_err(failure)?;
                Ok(json!({}))
            }
            ext::method::SESSION_OPEN => {
                let open: OpenSession = params(p)?;
                let s = plugin.settings().await?;
                if !open.cwd.starts_with('/') {
                    return Err(RpcError::refused(format!("{} isn't an absolute directory", open.cwd)));
                }
                let (session, block) = s
                    .rex
                    .new_session(&open.label, &open.cwd, &open.harness, &open.args, &open.env)
                    .await
                    .map_err(failure)?;
                let ready = wait_ready(&s, &session, &block, &open.harness).await;
                let session_id = ready.as_ref().ok().cloned().flatten();
                // The session is up either way: a prompt that doesn't go in is reported, not a failed open. With no
                // prompt, an agent that's slow to take input isn't an error either.
                let prompt_error = match (&open.prompt, ready) {
                    (None, _) => None,
                    (Some(_), Err(e)) => Some(e),
                    (Some(text), Ok(_)) => {
                        s.rex.type_message(&session, &block, text).await.err().map(|e| e.message().to_string())
                    }
                };
                // Known at once, so its status changes arrive as updates before the node lists it again.
                let known = Known {
                    session: session.clone(),
                    session_id: session_id.clone().unwrap_or_else(|| unnamed_session_id(&block)),
                    harness: open.harness.clone(),
                    status: Status::Unknown,
                    title: None,
                };
                plugin.blocks.lock().await.insert(block.clone(), known);
                answer(&OpenedSession { address: block, session_id, prompt_error })
            }
            // The node types messages itself (`keys`), reading the input box first so a message never lands in what
            // the person is writing (sc-12951, as sc-12874 did for herdr): this plugin never pastes one in blind.
            ext::method::SESSION_DELIVER => Err(RpcError::new(
                code::NO_CHANNEL,
                "the Rex plugin doesn't type messages in itself: the node types them, once the input box reads empty",
            )),
            ext::method::SESSION_KEYS => {
                let k: ext::SessionKeys = params(p)?;
                let s = plugin.settings().await?;
                let (session, block) = plugin.locate(&k.session_id).await?;
                s.rex.keys(&session, &block, &k.steps).await.map_err(failure)?;
                Ok(json!({}))
            }
            ext::method::SESSION_SCREEN => {
                let id = p["sessionId"].as_str().ok_or_else(|| RpcError::invalid_params("sessionId"))?.to_string();
                let lines = p["lines"].as_u64().unwrap_or(60).clamp(1, 400);
                let ansi = p["ansi"].as_bool().unwrap_or(false);
                let s = plugin.settings().await?;
                let (session, block) = plugin.locate(&id).await?;
                let text = s.rex.screen(&session, &block, lines, ansi).await.map_err(failure)?;
                Ok(json!({"text": text, "ansi": ansi}))
            }
            _ => Err(RpcError::method_not_found(method)),
        }
    }

    async fn notification(&self, _peer: &Peer, method: &str, p: Value) {
        if method == acp::method::SESSION_CANCEL {
            let Ok(r) = serde_json::from_value::<SessionRef>(p) else { return };
            let plugin = &self.0;
            let (Ok(s), Ok((session, block))) = (plugin.settings().await, plugin.locate(&r.session_id).await) else {
                return;
            };
            if let Err(e) = s.rex.interrupt(&session, &block).await {
                tracing::warn!("interrupting {}: {e:?}", r.session_id);
            }
        }
    }
}

// ---------------------------------------------------------------- events

/// Follow Rex's events for as long as the plugin runs. When the server isn't running, try again with backoff.
async fn events(plugin: Arc<Plugin>, peer: Peer) {
    let mut backoff = Duration::from_secs(1);
    while !peer.is_closed() {
        let Ok(settings) = plugin.settings().await else { return };
        match settings.rex.events() {
            Ok(mut stream) => {
                // Whatever happened while unsubscribed: have the node read everything again.
                changed(&peer);
                let opened = tokio::time::Instant::now();
                while let Ok(Some(event)) = stream.next().await {
                    handle(&plugin, &settings, &peer, event).await;
                }
                if opened.elapsed() > Duration::from_secs(10) {
                    backoff = Duration::from_secs(1);
                }
                changed(&peer);
            }
            Err(e) => tracing::debug!("rex events: {}", e.message()),
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(Duration::from_secs(30));
    }
}

fn update(peer: &Peer, session_id: &str, meta: SessionMeta) {
    fleetlayer_plugin::session_updated(peer, session_id, &meta, None);
}

fn ended(peer: &Peer, session_id: &str, how: How) {
    peer.notify(ext::method::SESSION_ENDED, &SessionEnded { session_id: session_id.into(), at: Timestamp::now(), how });
}

fn changed(peer: &Peer) {
    peer.notify(ext::method::SESSIONS_CHANGED, &json!({}));
}

async fn handle(plugin: &Arc<Plugin>, s: &Settings, peer: &Peer, event: Event) {
    match event {
        Event::Status { session, block } => {
            let Some(known) = plugin.blocks.lock().await.get(&block).cloned() else {
                // A terminal not listed yet: an agent may have started reporting in it.
                changed(peer);
                return;
            };
            let Ok(status) = s.rex.status_of(&session, &block).await else { return };
            let mut sid = known.session_id.clone();
            // An unnamed Claude Code session got its ID.
            if sid.starts_with('@')
                && known.harness == "claude"
                && let Some(new) = s.rex.claude_session_of(&session, &block, &s.claude_sessions).await
            {
                peer.notify(ext::method::SESSION_RENAMED, &SessionRenamed { from: sid.clone(), to: new.clone() });
                sid = new;
            }
            if let Some(k) = plugin.blocks.lock().await.get_mut(&block) {
                k.session_id = sid.clone();
                k.status = status;
            }
            let named = Some(!sid.starts_with('@'));
            update(
                peer,
                &sid,
                SessionMeta {
                    status: Some(status),
                    status_changed_at: Some(changed_at(&block, status)),
                    named,
                    ..Default::default()
                },
            );
        }
        Event::Process { session, block } => {
            let known = plugin.blocks.lock().await.get(&block).cloned();
            match known {
                // The agent may have exited back to a shell: check what runs there now.
                Some(k) => {
                    let still = s.rex.snapshot(&s.claude_sessions).await.ok().is_some_and(|agents| {
                        agents.iter().any(|a| a.block == block && a.session == session && a.harness == k.harness)
                    });
                    if !still {
                        plugin.blocks.lock().await.remove(&block);
                        ended(
                            peer,
                            &k.session_id,
                            How::AgentExited { final_status: Some(k.status), terminal_closed: false },
                        );
                    }
                }
                None => changed(peer),
            }
        }
        // A new title renames the tab of a window without a label of its own: have the node list again. Agents
        // retitle as they go (a spinner frame each moment, for some), so only a different title counts.
        Event::Title { block, title, .. } => {
            let mut blocks = plugin.blocks.lock().await;
            if let Some(k) = blocks.get_mut(&block) {
                let title = crate::rex::clean_title(&title);
                if k.title != title {
                    k.title = title;
                    drop(blocks);
                    changed(peer);
                }
            }
        }
        Event::BlockClosed { block, .. } => {
            if let Some(k) = plugin.blocks.lock().await.remove(&block) {
                ended(peer, &k.session_id, How::TabClosed);
            }
        }
        Event::SessionDestroyed { session } => {
            let mut blocks = plugin.blocks.lock().await;
            let gone: Vec<String> =
                blocks.iter().filter(|(_, k)| k.session == session).map(|(b, _)| b.clone()).collect();
            for b in gone {
                if let Some(k) = blocks.remove(&b) {
                    ended(peer, &k.session_id, How::TabClosed);
                }
            }
        }
        Event::Changed => changed(peer),
        Event::Other => {}
    }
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
            eprintln!(
                "usage: fleetlayer-rex terminal <observe|control> <session> <block> <cols> <rows> <rex> [<server>]"
            );
            std::process::exit(2);
        };
        if let Err(e) = terminal::run(a).await {
            eprintln!("fleetlayer-rex terminal: {e}");
            std::process::exit(1);
        }
        return;
    }
    fleetlayer_plugin::serve_stdio(Arc::new(Shared(Arc::new(Plugin::default())))).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminals_stream_through_the_plugins_own_helper() {
        let rex = Rex { program: "/usr/bin/rex".into(), server: Some("ssh://build".into()) };
        let c = terminal_command(&rex, "session:a", "block:b", ext::TerminalMode::Control, 100, 30);
        assert_eq!(c.args, ["terminal", "control", "session:a", "block:b", "100", "30", "/usr/bin/rex", "ssh://build"]);
        let c =
            terminal_command(&Rex { program: "rex".into(), server: None }, "s", "b", ext::TerminalMode::Observe, 3, 1);
        assert_eq!(c.args, ["terminal", "observe", "s", "b", "20", "5", "rex"], "a usable minimum size, no server");
        let c = terminal_command(&rex, "s", "b", ext::TerminalMode::Input, 80, 24);
        assert_eq!(c.args[1], "input", "input mode types without taking the block's size");
    }

    #[test]
    fn an_unnamed_agent_is_addressed_by_its_block() {
        let a = Agent {
            session: "session:a".into(),
            session_label: Some("planning".into()),
            window: "window:w".into(),
            window_label: None,
            title: None,
            block: "block:b".into(),
            block_label: None,
            harness: "codex".into(),
            session_id: None,
            cwd: Some("/w".into()),
            status: Status::Idle,
            tab: Some("planning".into()),
            human_attached: Some(false),
        };
        let info = session_info(&a);
        assert_eq!(info.session_id, "@block:b");
        // A later list of the same status reports when it changed, not when it was listed.
        let first: SessionMeta = ext::get_meta(info.meta.as_ref(), meta_key::SESSION).unwrap().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        let again: SessionMeta = ext::get_meta(session_info(&a).meta.as_ref(), meta_key::SESSION).unwrap().unwrap();
        assert_eq!(first.status_changed_at, again.status_changed_at);
        let working = Agent { status: Status::Working, ..a.clone() };
        let moved: SessionMeta =
            ext::get_meta(session_info(&working).meta.as_ref(), meta_key::SESSION).unwrap().unwrap();
        assert!(moved.status_changed_at > first.status_changed_at);
        let meta: SessionMeta = ext::get_meta(info.meta.as_ref(), meta_key::SESSION).unwrap().unwrap();
        assert_eq!(meta.tab.as_deref(), Some("planning"));
        assert_eq!(meta.named, Some(false));
        assert_eq!(meta.opens_in.as_deref(), Some("Rex"));
    }

    /// A fake `rex` that fails every call with `stderr`, as Rex does.
    fn failing_rex(dir: &std::path::Path, stderr: &str, server: Option<&str>) -> Plugin {
        use std::os::unix::fs::PermissionsExt;
        let program = dir.join("rex");
        std::fs::write(&program, format!("#!/bin/sh\nprintf '%s\\n' '{stderr}' >&2\nexit 1\n")).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let settings = Settings {
            rex: Rex { program: program.display().to_string(), server: server.map(str::to_string) },
            claude_sessions: dir.join("sessions"),
        };
        let plugin = Plugin::default();
        *plugin.settings.try_lock().unwrap() = Some(Arc::new(settings));
        plugin
    }

    /// A person quitting Rex.app, with the plugin's autostart off, leaves no sessions to list: not a failing plugin,
    /// so the node stays healthy (sc-11780). A Rex that's there but won't answer still fails.
    #[tokio::test]
    async fn a_closed_rex_has_no_sessions_and_a_broken_one_fails() {
        let dir = tempfile::tempdir().unwrap();
        let closed = failing_rex(
            dir.path(),
            "Error: no Rex server is running at /tmp/rex/server.sock, and autostart is disabled",
            None,
        );
        assert!(closed.snapshot().await.unwrap().is_empty());
        let e = closed.locate("@b1").await.unwrap_err();
        assert_eq!(e.code, code::NOT_HERE, "{}", e.message);

        assert_eq!(*closed.rex_open.lock().await, Some(false));
        let report = status_report(false, None);
        assert_eq!((report.problem, report.detail["note"].as_str()), (None, Some(CLOSED_NOTE)));
        assert!(status_report(false, Some("ssh://build")).problem.is_some(), "another machine's Rex runs as a service");
        assert_eq!(status_report(true, None).problem, None);

        let other = tempfile::tempdir().unwrap();
        let broken = failing_rex(other.path(), "Error: connecting to /tmp/rex/server.sock: Connection refused", None);
        let e = broken.snapshot().await.unwrap_err();
        assert!(e.message.contains("Connection refused"), "{}", e.message);

        // Rex on another machine runs as a service: its server missing fails the list, so the node keeps the sessions
        // it knew rather than reading them as ended.
        let third = tempfile::tempdir().unwrap();
        let remote = failing_rex(
            third.path(),
            "Error: no Rex server is running at /srv/rex/server.sock, and autostart is disabled",
            Some("ssh://build"),
        );
        assert!(remote.snapshot().await.is_err());
        assert_eq!(*remote.rex_open.lock().await, Some(false), "and its status says so");
    }
}
