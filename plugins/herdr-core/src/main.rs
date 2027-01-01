//! fleetlayer-herdr-core: the Fleetlayer adapter for herdr-core (`hc`), a terminal runtime for coding agents whose
//! terminals stay alive after their viewer leaves. It takes the session-manager role (`docs/protocol.md` section 4):
//! lists the agents running in this machine's herdr-core terminals as sessions, with their status from program status
//! reports (OSC 7501), follows changes on herdr-core's event stream, opens and closes sessions, interrupts and sends
//! messages, and streams terminals for `fleetlayer attach`. It talks to the core over its Unix socket (JSON-RPC, the
//! interface `hc schema` describes) and never takes a terminal over: apps that show herdr-core's terminals keep working.
//!
//! A session's address is its terminal's address as herdr-core names it (`t7`). Terminals on machines the core added
//! (`box/t7`) aren't listed: each machine's own node lists its sessions.
//!
//! Config (its section of the node's config, all optional):
//! - `socket`: herdr-core's socket (default: `HC_SOCKET`, else herdr-core's own default for the session).
//! - `claude_dir`: Claude Code's directory, where its session registry is (default `CLAUDE_CONFIG_DIR` or
//!   `~/.claude`).

mod hc;
mod terminal;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use fleetlayer_plugin::{Handler, Peer, answer, params};
use fleetlayer_protocol::acp::{self, Capabilities, Implementation, InitializeRequest, InitializeResponse};
use fleetlayer_protocol::acp::{ListSessionsResponse, SessionInfo, SessionRef};
use fleetlayer_protocol::ext::{self, How, NodeMeta, PluginMeta, Roles, SessionManagerRole, meta_key};
use fleetlayer_protocol::ext::{OpenSession, OpenedSession};
use fleetlayer_protocol::ext::{SessionEnded, SessionMeta, SessionRenamed, Status, unnamed_session_id};
use fleetlayer_protocol::rpc::{RpcError, code};
use jiff::Timestamp;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::hc::{Agent, Core, Failure, Note, Terminal};

#[derive(Debug, Default, Deserialize)]
struct Config {
    socket: Option<PathBuf>,
    claude_dir: Option<PathBuf>,
}

struct Settings {
    core: Core,
    claude_sessions: PathBuf,
}

/// What the plugin last told the node about a terminal that runs an agent.
#[derive(Debug, Clone, PartialEq)]
struct Known {
    session_id: String,
    harness: String,
    status: Status,
    tab: String,
}

#[derive(Default)]
struct Plugin {
    settings: Mutex<Option<Arc<Settings>>>,
    /// herdr-core's records of its terminals, by address, as the last list or event left them.
    terminals: Mutex<BTreeMap<String, Value>>,
    /// Each agent terminal's address → what the node knows it by.
    known: Mutex<HashMap<String, Known>>,
    events_started: Mutex<bool>,
    /// Whether the core answered last time (None before the first try), told to [`report_status`] when it changes.
    core_up: Mutex<Option<bool>>,
    core_changed: tokio::sync::Notify,
}

fn session_id(a: &Agent) -> String {
    a.session_id.clone().unwrap_or_else(|| unnamed_session_id(&a.address))
}

fn known(a: &Agent) -> Known {
    Known { session_id: session_id(a), harness: a.harness.clone(), status: a.status, tab: a.tab.clone() }
}

fn session_info(a: &Agent, order: usize) -> SessionInfo {
    let meta = SessionMeta {
        harness: Some(a.harness.clone()),
        address: Some(a.address.clone()),
        named: Some(a.session_id.is_some()),
        tab: Some(a.tab.clone()),
        order: u32::try_from(order).ok(),
        status: Some(a.status),
        status_changed_at: a.status_changed_at,
        running: Some(true),
        opens_in: Some("herdr-core".into()),
        ..Default::default()
    };
    SessionInfo {
        session_id: session_id(a),
        cwd: a.cwd.clone(),
        title: Some(a.tab.clone()),
        updated_at: Some(Timestamp::now()),
        meta: Some(ext::meta_with(meta_key::SESSION, &meta)),
    }
}

fn failure(e: Failure) -> RpcError {
    match e {
        Failure::NotHere(m) => RpcError::not_here(m),
        Failure::Blocked(m) => RpcError::new(code::BUSY, format!("it's waiting on a person: {m}")),
        Failure::NoCore(m) => RpcError::not_here(format!("herdr-core isn't running on this machine: {m}")),
        Failure::Other(m) => RpcError::refused(m),
    }
}

/// `SESSION_KEYS`' steps as the bytes a keyboard sends: keys by name (several, space-separated), text as typed, and a
/// paste bracketed so the program takes its newlines as part of it.
fn key_chunks(steps: &[ext::KeyStep]) -> Result<Vec<Vec<u8>>, RpcError> {
    steps
        .iter()
        .map(|step| match step {
            ext::KeyStep::Key(k) => k
                .split_whitespace()
                .map(|name| {
                    fleetlayer_plugin::keys::key_bytes(name)
                        .ok_or_else(|| RpcError::invalid_params(format!("unknown key {name:?}")))
                })
                .collect::<Result<String, _>>()
                .map(String::into_bytes),
            ext::KeyStep::Text(t) => Ok(t.clone().into_bytes()),
            ext::KeyStep::Paste(t) => Ok(terminal::paste_bytes(t)),
        })
        .collect()
}

fn not_running(session_id: &str) -> RpcError {
    RpcError::not_here(format!("session {session_id} isn't running in herdr-core on this machine"))
}

/// Claude Code's directory: `CLAUDE_CONFIG_DIR`, else `~/.claude`.
fn claude_dir(home: &Path) -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).unwrap_or_else(|| home.join(".claude"))
}

/// A configured path with a leading `~` (`~` or `~/…`) as a path in the person's home; any other path as it is.
pub fn expand_home(home: &Path, p: PathBuf) -> PathBuf {
    match p.strip_prefix("~") {
        Ok(rest) => home.join(rest),
        Err(_) => p,
    }
}

impl Plugin {
    async fn settings(&self) -> Result<Arc<Settings>, RpcError> {
        self.settings.lock().await.clone().ok_or_else(|| RpcError::refused("initialize first"))
    }

    /// The agents among the terminals as last recorded, in herdr-core's order.
    async fn agents(&self, s: &Settings) -> Vec<Agent> {
        let regs = hc::claude_registrations(&s.claude_sessions).await;
        let terminals = self.terminals.lock().await;
        terminals.values().filter_map(Terminal::from_value).filter_map(|t| hc::agent(&t, &regs)).collect()
    }

    /// Every agent in this machine's herdr-core terminals, or none while the core isn't running: nobody has started it
    /// since the machine booted, or it stopped, and that's not a failing plugin. A core that's there but fails still
    /// fails the list, so the node keeps its sessions as last known.
    async fn snapshot(&self) -> Result<Vec<Agent>, RpcError> {
        let s = self.settings().await?;
        let terminals = match s.core.list().await {
            Ok(t) => {
                self.core_is(true, "").await;
                t
            }
            Err(Failure::NoCore(m)) => {
                self.core_is(false, &m).await;
                vec![]
            }
            Err(e) => return Err(failure(e)),
        };
        *self.terminals.lock().await = by_address(terminals);
        let agents = self.agents(&s).await;
        *self.known.lock().await = agents.iter().map(|a| (a.address.clone(), known(a))).collect();
        Ok(agents)
    }

    /// The terminal a Fleetlayer session ID names (`@<address>` or a named session), taking a fresh snapshot when the
    /// last one doesn't have it.
    async fn locate(&self, session_id: &str) -> Result<String, RpcError> {
        let find = |known: &HashMap<String, Known>| {
            known
                .iter()
                .find(|(a, k)| k.session_id == session_id || session_id.strip_prefix('@') == Some(a.as_str()))
                .map(|(a, _)| a.clone())
        };
        if let Some(found) = find(&*self.known.lock().await) {
            return Ok(found);
        }
        self.snapshot().await?;
        find(&*self.known.lock().await).ok_or_else(|| not_running(session_id))
    }

    async fn ensure_events(self: &Arc<Self>, peer: &Peer) {
        let mut started = self.events_started.lock().await;
        if !*started {
            *started = true;
            tokio::spawn(events(self.clone(), peer.clone()));
            tokio::spawn(report_status(self.clone(), peer.clone()));
        }
    }

    /// The core answers, or doesn't (`why`), as a call just found: logged and reported when it changes. Answers
    /// whether it changed.
    async fn core_is(&self, up: bool, why: &str) -> bool {
        let mut now = self.core_up.lock().await;
        if *now == Some(up) {
            return false;
        }
        match (up, now.is_some()) {
            (true, true) => tracing::info!("herdr-core is running again"),
            (false, _) => tracing::info!("herdr-core isn't running, so it has no sessions to list: {why}"),
            (true, false) => {}
        }
        *now = Some(up);
        self.core_changed.notify_waiters();
        true
    }
}

fn by_address(terminals: Vec<Value>) -> BTreeMap<String, Value> {
    terminals.into_iter().filter_map(|t| Some((t.get("address")?.as_str()?.to_string(), t.clone()))).collect()
}

/// What the plugin's status says while the core isn't running.
const STOPPED_NOTE: &str = "herdr-core isn't running; its sessions will be listed when it starts";

/// Say whether the core is running (`_fleetlayer.dev/plugin/status`) when that changes, and at least once a minute
/// while the plugin runs, so the node doesn't take its quiet for a stuck plugin. A core that isn't running is a note,
/// not a problem: herdr-core starts when something first needs it.
async fn report_status(plugin: Arc<Plugin>, peer: Peer) {
    while !peer.is_closed() {
        if let Some(up) = *plugin.core_up.lock().await {
            peer.notify(ext::method::PLUGIN_STATUS, &status_report(up));
        }
        let _ = tokio::time::timeout(Duration::from_secs(50), plugin.core_changed.notified()).await;
    }
}

fn status_report(up: bool) -> ext::PluginStatusReport {
    let detail = if up { json!({"core": "running"}) } else { json!({"core": "stopped", "note": STOPPED_NOTE}) };
    ext::PluginStatusReport { problem: None, detail }
}

/// The node runs this plugin's own program as the terminal helper (`terminal.rs`).
fn terminal_command(core: &Core, address: &str, mode: ext::TerminalMode, cols: u16, rows: u16) -> ext::TerminalCommand {
    let helper =
        std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "fleetlayer-herdr-core".into());
    let mode = match mode {
        ext::TerminalMode::Observe => terminal::Mode::Observe,
        ext::TerminalMode::Input => terminal::Mode::Input,
        ext::TerminalMode::Control => terminal::Mode::Control,
    };
    let args = terminal::helper_args(mode, address, cols.max(20), rows.max(5), &core.socket);
    ext::TerminalCommand { command: helper, args, ..Default::default() }
}

/// `terminal.run`'s params for a new session: the agent with its arguments, in `cwd`, with the session's variables,
/// labelled with its tab, and with no parent terminal, so it outlives whatever asked.
fn run_params(open: &OpenSession) -> Value {
    let mut argv = vec![open.harness.clone()];
    argv.extend(open.args.iter().cloned());
    json!({
        "argv": argv,
        "cwd": open.cwd,
        "env": open.env,
        "labels": {hc::TAB_LABEL: open.label},
        "no_parent": true,
    })
}

/// Wait until a new agent takes input: it reports that it's at rest, or (for an agent that doesn't report a status)
/// Claude Code has registered it, or nothing reported for a few seconds. Up to a minute. Answers its session ID when
/// Claude Code named it.
async fn wait_ready(s: &Settings, address: &str, harness: &str) -> Result<Option<String>, String> {
    let started = tokio::time::Instant::now();
    let mut named_at = None;
    loop {
        if started.elapsed() > Duration::from_secs(60) {
            return Err(format!("{harness} didn't take input within a minute"));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        let t = match s.core.call("terminal.get", json!({"terminal": address})).await {
            Ok(v) => Terminal::from_value(&v).unwrap_or_default(),
            Err(Failure::NotHere(_)) => return Err(format!("{harness} exited before it took input")),
            Err(Failure::NoCore(m)) => return Err(format!("herdr-core stopped before {harness} took input: {m}")),
            Err(e) => {
                tracing::debug!("waiting for {harness}: {}", e.message());
                continue;
            }
        };
        if t.state == "finished" {
            return Err(format!("{harness} exited before it took input"));
        }
        let regs = hc::claude_registrations(&s.claude_sessions).await;
        let sid = hc::claude_session(harness, &t, &regs);
        if sid.is_some() {
            named_at.get_or_insert_with(tokio::time::Instant::now);
        }
        let quiet_for = |d: u64| named_at.is_some_and(|at: tokio::time::Instant| at.elapsed() > Duration::from_secs(d));
        match hc::status(&t) {
            Status::Idle | Status::Done => return Ok(sid),
            Status::Unknown if quiet_for(3) => return Ok(sid),
            Status::Unknown if harness != "claude" && started.elapsed() > Duration::from_secs(5) => return Ok(None),
            _ => {}
        }
    }
}

/// How long a send may take: herdr-core holds it up to 60 seconds for a person's unsent draft.
const SEND_TIMEOUT: Duration = Duration::from_secs(90);

async fn send(s: &Settings, address: &str, text: &str) -> Result<(), Failure> {
    s.core.call_within("terminal.send", json!({"terminal": address, "text": text}), SEND_TIMEOUT).await.map(|_| ())
}

/// The plugin's settings, from its section of the node's config.
fn settings_from(req: InitializeRequest) -> Result<Settings, RpcError> {
    let node: Option<NodeMeta> =
        ext::get_meta(req.client_capabilities.meta.as_ref(), meta_key::NODE).map_err(RpcError::invalid_params)?;
    let Some(node) = node else { return Err(RpcError::refused("fleetlayer-herdr-core runs under a Fleetlayer node")) };
    let config: Config = serde_json::from_value(node.config).unwrap_or_default();
    let home = PathBuf::from(&node.home);
    let socket = match config.socket {
        Some(s) => expand_home(&home, s),
        None => hc::socket_path(&home, &|k: &str| std::env::var(k).ok()),
    };
    let claude = config.claude_dir.map_or_else(|| claude_dir(&home), |d| expand_home(&home, d));
    Ok(Settings { core: Core { socket }, claude_sessions: claude.join("sessions") })
}

/// The handler is an `Arc<Plugin>` so the events task can share the plugin's state.
struct Shared(Arc<Plugin>);

#[async_trait]
impl Handler for Shared {
    async fn request(&self, peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
        let plugin = &self.0;
        match method {
            acp::method::INITIALIZE => {
                *plugin.settings.lock().await = Some(Arc::new(settings_from(params(p)?)?));
                // No `harnesses`: it runs a harness's name as a program, so it launches only what a harness plugin
                // offers. `keys`: the node types messages in itself, once the input box reads empty (sc-13524). No
                // chat, groups or renaming yet.
                let role = SessionManagerRole {
                    open: true,
                    close: true,
                    interrupt: true,
                    deliver: true,
                    events: true,
                    terminal: true,
                    keys: true,
                    ..Default::default()
                };
                let meta = PluginMeta::new(Roles { session_manager: Some(role), ..Default::default() });
                answer(&InitializeResponse {
                    protocol_version: fleetlayer_protocol::ACP_PROTOCOL,
                    agent_capabilities: Capabilities {
                        meta: Some(ext::meta_with(meta_key::PLUGIN, &meta)),
                        ..Default::default()
                    },
                    agent_info: Some(Implementation {
                        name: "fleetlayer-herdr-core".into(),
                        title: Some("herdr-core".into()),
                        version: env!("CARGO_PKG_VERSION").into(),
                    }),
                    auth_methods: vec![],
                })
            }
            ext::method::PING => Ok(json!({})),
            ext::method::TERMINAL_COMMAND => {
                let r: ext::TerminalCommandRequest = params(p)?;
                let s = plugin.settings().await?;
                let address = plugin.locate(&r.session_id).await?;
                answer(&terminal_command(&s.core, &address, r.mode, r.cols, r.rows))
            }
            acp::method::SESSION_LIST => {
                let agents = plugin.snapshot().await?;
                plugin.ensure_events(peer).await;
                let sessions = agents.iter().enumerate().map(|(n, a)| session_info(a, n)).collect();
                answer(&ListSessionsResponse { sessions, next_cursor: None })
            }
            acp::method::SESSION_CLOSE => {
                let r: SessionRef = params(p)?;
                let s = plugin.settings().await?;
                let address = plugin.locate(&r.session_id).await?;
                s.core.call("terminal.kill", json!({"terminal": address})).await.map_err(failure)?;
                Ok(json!({}))
            }
            ext::method::SESSION_OPEN => {
                let open: OpenSession = params(p)?;
                let s = plugin.settings().await?;
                if !open.cwd.starts_with('/') {
                    return Err(RpcError::refused(format!("{} isn't an absolute directory", open.cwd)));
                }
                if open.surface.as_deref() == Some("chat") {
                    return Err(RpcError::refused("herdr-core opens sessions in terminals, not as chats"));
                }
                let run = s.core.call("terminal.run", run_params(&open)).await.map_err(failure)?;
                let address = run
                    .get("address")
                    .and_then(Value::as_str)
                    .ok_or_else(|| RpcError::refused("herdr-core's terminal.run named no terminal"))?
                    .to_string();
                plugin.core_is(true, "").await;
                let ready = wait_ready(&s, &address, &open.harness).await;
                let session_id = ready.as_ref().ok().cloned().flatten();
                // The session is up either way: a prompt that doesn't go in is reported, not a failed open. With no
                // prompt, an agent that's slow to take input isn't an error either.
                let prompt_error = match (&open.prompt, ready) {
                    (None, _) => None,
                    (Some(_), Err(e)) => Some(e),
                    (Some(text), Ok(_)) => send(&s, &address, text).await.err().map(|e| e.message().to_string()),
                };
                // Known at once, so its status changes arrive as updates before the node lists it again.
                let k = Known {
                    session_id: session_id.clone().unwrap_or_else(|| unnamed_session_id(&address)),
                    harness: open.harness.clone(),
                    status: Status::Unknown,
                    tab: open.label.clone(),
                };
                plugin.known.lock().await.insert(address.clone(), k);
                answer(&OpenedSession { address, session_id, prompt_error })
            }
            // herdr-core's `terminal.send` waits at most 60 seconds for a person's draft, then pastes after it and
            // presses Enter, which sends the draft too. So the node types messages in itself, with SESSION_KEYS once
            // the input box reads empty (sc-13524).
            ext::method::SESSION_DELIVER => Err(RpcError::new(
                code::NO_CHANNEL,
                "the herdr-core plugin doesn't type messages in itself: the node types them, once the input box reads empty",
            )),
            ext::method::SESSION_KEYS => {
                let k: ext::SessionKeys = params(p)?;
                let s = plugin.settings().await?;
                let address = plugin.locate(&k.session_id).await?;
                let chunks = key_chunks(&k.steps)?;
                terminal::type_into(&s.core, &address, &chunks).await.map_err(failure)?;
                Ok(json!({}))
            }
            ext::method::SESSION_SCREEN => {
                let id = p["sessionId"].as_str().ok_or_else(|| RpcError::invalid_params("sessionId"))?.to_string();
                let lines = p["lines"].as_u64().unwrap_or(60).clamp(1, 400);
                let s = plugin.settings().await?;
                let address = plugin.locate(&id).await?;
                let text =
                    terminal::screen(&s.core, &address, usize::try_from(lines).unwrap_or(60)).await.map_err(failure)?;
                // terminal.read gives plain text: no colours, whatever was asked.
                Ok(json!({"text": text, "ansi": false}))
            }
            _ => Err(RpcError::method_not_found(method)),
        }
    }

    async fn notification(&self, _peer: &Peer, method: &str, p: Value) {
        if method == acp::method::SESSION_CANCEL {
            let Ok(r) = serde_json::from_value::<SessionRef>(p) else { return };
            let plugin = &self.0;
            let (Ok(s), Ok(address)) = (plugin.settings().await, plugin.locate(&r.session_id).await) else { return };
            // It presses the agent's stop key and watches a few seconds for an effect; nobody waits on the answer.
            if let Err(e) = s.core.call("terminal.interrupt", json!({"terminal": address, "timeout": 3})).await {
                tracing::warn!("interrupting {}: {e:?}", r.session_id);
            }
        }
    }
}

// ---------------------------------------------------------------- events

/// Longest quiet on the event stream before it counts as dead: herdr-core sends a heartbeat every 15 seconds.
const STREAM_QUIET: Duration = Duration::from_secs(45);

/// Follow herdr-core's events for as long as the plugin runs. While the core isn't running, try again with backoff.
async fn events(plugin: Arc<Plugin>, peer: Peer) {
    let mut backoff = Duration::from_secs(1);
    while !peer.is_closed() {
        let Ok(settings) = plugin.settings().await else { return };
        match settings.core.subscribe().await {
            Ok((seq, terminals, mut stream)) => {
                plugin.core_is(true, "").await;
                // Whatever happened while unsubscribed: the new snapshot replaces the old.
                replace(&plugin, &settings, &peer, terminals).await;
                let mut seq = seq;
                let opened = tokio::time::Instant::now();
                while let Ok(Ok(Some(note))) = tokio::time::timeout(STREAM_QUIET, stream.next()).await {
                    handle(&plugin, &settings, &peer, &mut seq, note).await;
                }
                // The core restarts for an update while its terminals keep running: after a stream that ran a while,
                // try again at once, before anything is said to have ended.
                if opened.elapsed() > Duration::from_secs(10) {
                    backoff = Duration::from_secs(1);
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    continue;
                }
            }
            Err(Failure::NoCore(m)) => {
                if plugin.core_is(false, &m).await {
                    // Its sessions went with it: have the node list again (none).
                    changed(&peer);
                }
            }
            Err(e) => tracing::debug!("herdr-core events: {}", e.message()),
        }
        let pause = backoff;
        backoff = Duration::from_secs(30).min(pause * 2);
        tokio::time::sleep(pause).await;
    }
}

fn ended(peer: &Peer, session_id: &str, how: How) {
    peer.notify(ext::method::SESSION_ENDED, &SessionEnded { session_id: session_id.into(), at: Timestamp::now(), how });
}

fn changed(peer: &Peer) {
    peer.notify(ext::method::SESSIONS_CHANGED, &json!({}));
}

/// A fresh snapshot (a new subscription, or `missed`) replaces the terminals, and every session is settled against
/// it. The node lists again once, for whatever the snapshot adds.
async fn replace(plugin: &Arc<Plugin>, s: &Settings, peer: &Peer, terminals: Vec<Value>) {
    *plugin.terminals.lock().await = by_address(terminals);
    let addresses: BTreeSet<String> = {
        let known = plugin.known.lock().await;
        let terminals = plugin.terminals.lock().await;
        known.keys().chain(terminals.keys()).cloned().collect()
    };
    let mut relist = false;
    for address in addresses {
        relist |= settle(plugin, s, peer, &address, None).await;
    }
    if relist {
        changed(peer);
    }
}

async fn handle(plugin: &Arc<Plugin>, s: &Settings, peer: &Peer, seq: &mut u64, note: Note) {
    match note {
        Note::Event { seq: n, kind, terminal, data } => {
            // After a `missed` snapshot, events it already holds are dropped.
            if n <= *seq {
                return;
            }
            *seq = n;
            {
                let mut terminals = plugin.terminals.lock().await;
                let before = terminals.remove(&terminal);
                if let Some(after) = hc::apply(before, &kind, &data) {
                    terminals.insert(terminal.clone(), after);
                }
            }
            if settle(plugin, s, peer, &terminal, Some((&kind, &data))).await {
                changed(peer);
            }
        }
        Note::Missed { seq: n, terminals } => {
            *seq = n;
            replace(plugin, s, peer, terminals).await;
        }
        Note::Heartbeat { seq: n } => *seq = (*seq).max(n),
        Note::Other => {}
    }
}

/// How a session ended, from the event that ended it (None: a snapshot no longer has it).
fn how_it_ended(event: Option<(&str, &Value)>, last: Status) -> How {
    let exited = |terminal_closed| How::AgentExited { final_status: Some(last), terminal_closed };
    match event {
        Some(("finished", data)) if data.get("reason").and_then(Value::as_str) == Some("killed") => How::TabClosed,
        Some(("finished", _)) => exited(true),
        // Lost, or back to a shell: the terminal stays.
        Some(("lost" | "foreground", _)) => exited(false),
        _ => How::TabClosed,
    }
}

/// Compare what the node knows about a terminal with its record now, and tell the node what changed. Answers whether
/// the node should list again (an agent it doesn't know yet, or a new tab name).
async fn settle(plugin: &Arc<Plugin>, s: &Settings, peer: &Peer, address: &str, event: Option<(&str, &Value)>) -> bool {
    let record = plugin.terminals.lock().await.get(address).and_then(Terminal::from_value);
    let now = match record {
        Some(t) if t.is_local() => {
            let regs = hc::claude_registrations(&s.claude_sessions).await;
            hc::agent(&t, &regs)
        }
        _ => None,
    };
    let mut knowns = plugin.known.lock().await;
    let before = knowns.get(address).cloned();
    match (before, now) {
        (None, None) => false,
        (None, Some(_)) => true,
        (Some(k), None) => {
            knowns.remove(address);
            ended(peer, &k.session_id, how_it_ended(event, k.status));
            false
        }
        (Some(k), Some(a)) if a.harness != k.harness => {
            // Another agent in the same terminal is a session of its own.
            knowns.remove(address);
            ended(peer, &k.session_id, How::AgentExited { final_status: Some(k.status), terminal_closed: false });
            true
        }
        (Some(k), Some(a)) => {
            let now = Known { tab: k.tab.clone(), ..known(&a) };
            // An unnamed Claude Code session got its ID.
            if k.session_id.starts_with('@') && !now.session_id.starts_with('@') {
                peer.notify(
                    ext::method::SESSION_RENAMED,
                    &SessionRenamed { from: k.session_id.clone(), to: now.session_id.clone() },
                );
            }
            if now.status != k.status || now.session_id != k.session_id {
                let meta = SessionMeta {
                    status: Some(a.status),
                    status_changed_at: a.status_changed_at,
                    named: Some(a.session_id.is_some()),
                    ..Default::default()
                };
                fleetlayer_plugin::session_updated(peer, &now.session_id, &meta, None);
            }
            knowns.insert(address.to_string(), Known { tab: a.tab.clone(), ..now });
            a.tab != k.tab
        }
    }
}

const HELPER_USAGE: &str =
    "usage: fleetlayer-herdr-core terminal <observe|input|control> <terminal> <cols> <rows> <socket>";

#[tokio::main]
async fn main() {
    let filter = tracing_subscriber::EnvFilter::from_env("FLEETLAYER_LOG");
    tracing_subscriber::fmt().with_writer(std::io::stderr).with_ansi(false).with_env_filter(filter).init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.split_first() {
        // The node runs the plugin's own program as the terminal helper for `fleetlayer attach`.
        Some((first, rest)) if first == "terminal" => {
            let code = match terminal::parse_args(rest) {
                None => {
                    eprintln!("{HELPER_USAGE}");
                    2
                }
                Some(a) => match terminal::run(a).await {
                    Ok(()) => 0,
                    Err(e) => {
                        eprintln!("fleetlayer-herdr-core terminal: {e}");
                        1
                    }
                },
            };
            std::process::exit(code);
        }
        _ => fleetlayer_plugin::serve_stdio(Arc::new(Shared(Arc::new(Plugin::default())))).await,
    }
}
