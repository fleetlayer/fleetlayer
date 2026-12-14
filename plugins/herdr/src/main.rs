//! fleetlayer-herdr: the Fleetlayer adapter for herdr. It takes the session-manager role (`docs/protocol.md` section
//! 4): lists herdr's agents as sessions, streams their status from herdr's event socket, opens and closes tabs,
//! interrupts and types messages in. It never takes a session over: the person keeps using herdr as before.
//!
//! Config (its section of the node's config, all optional):
//! - `program`: the herdr binary (default `herdr`).
//! - `machine`: the machine name herdr's `herdr://open` links use (default: the node's machine).
//! - `server_stopped`: what a herdr server that isn't running is. `note`: the person quit herdr, so there are no
//!   sessions, and the node is healthy (the default on macOS, a laptop's herdr). `problem`: its sessions can't be read,
//!   and the node's health says so (the default elsewhere, where herdr runs as a service).

mod herdr;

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
    self, Deliver, Delivered, How, NodeMeta, OpenSession, OpenedSession, PluginMeta, Roles, SessionEnded,
    SessionManagerRole, SessionMeta, SessionRenamed, Status, Via, meta_key, unnamed_session_id,
};
use fleetlayer_protocol::rpc::RpcError;
use jiff::Timestamp;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::herdr::{Event, Failure, SubscribeError};

#[derive(Debug, Default, Deserialize)]
struct Config {
    program: Option<String>,
    machine: Option<String>,
    server_stopped: Option<String>,
    /// Show sessions under their project's heading (the pane's `group` token): on wherever herdr takes pane tokens,
    /// unless this says `false`.
    groups: Option<bool>,
}

struct Settings {
    program: String,
    machine: String,
    /// A herdr server that isn't running lists no sessions, rather than failing the list (`server_stopped: note`).
    stopped_is_fine: bool,
    /// Claude Code's session registry, which tells a background session from the one a pane shows.
    claude_sessions: PathBuf,
}

/// `server_stopped`, or the platform's default: a Mac's herdr is one the person quits; elsewhere it runs as a service.
fn stopped_is_fine(setting: Option<&str>) -> bool {
    match setting {
        Some("note") => true,
        Some(_) => false,
        None => cfg!(target_os = "macos"),
    }
}

#[derive(Default)]
struct Plugin {
    settings: Mutex<Option<Arc<Settings>>>,
    /// The session ID the node knows each pane's session by (`@<pane>` while unnamed), from the last snapshot or event.
    panes: Mutex<HashMap<String, String>>,
    /// What each pane's foreground said about the session herdr reports for it (sc-11054).
    checked: Mutex<herdr::Checked>,
    /// Each pane's last status from `pane.updated` (stock herdr), so a title change isn't taken for a status change.
    statuses: Mutex<HashMap<String, Status>>,
    events_started: Mutex<bool>,
    /// Whether the events loop reaches herdr: None until its first try.
    herdr_up: Mutex<Option<bool>>,
    /// Wakes the status reporter when `herdr_up` changes.
    herdr_changed: tokio::sync::Notify,
    /// Whether it sets panes' groups (herdr takes pane tokens, and the config doesn't say no).
    groups: Mutex<bool>,
    /// Per pane, the group herdr shows and the one the node last asked for, to tell a person's pick from ours.
    group_of: Mutex<HashMap<String, Group>>,
}

/// A pane's group: what herdr shows (its `group` token), the one this plugin last put there, and the one the node
/// last asked for (`None` until it has said).
#[derive(Debug, Default, Clone)]
struct Group {
    shown: Option<String>,
    ours: Option<String>,
    sent: Option<Option<String>>,
}

/// Whether two groups are the same: herdr ignores case.
fn same_group(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
        (None, None) => true,
        _ => false,
    }
}

impl Group {
    /// A group the person set in herdr (its menu, or `herdr pane report-metadata` by hand): one it shows that this
    /// plugin didn't put there and that isn't what the node asks for. Known once the node has spoken for the pane. A
    /// pane with no group (removed, or a herdr server that lost its tokens) has no pick: the node's project goes back.
    fn picked(&self) -> Option<String> {
        let sent = self.sent.as_ref()?;
        let shown = self.shown.as_deref()?;
        let theirs = !same_group(self.ours.as_deref(), Some(shown)) && !same_group(sent.as_deref(), Some(shown));
        theirs.then(|| shown.to_string())
    }
}

/// What to do with a pane's group when the node asks for `want`, given the group it shows now and the one this plugin
/// last put there.
#[derive(Debug, PartialEq)]
enum GroupStep {
    /// It already shows `want`.
    Keep,
    /// Show `want`: the pane has no group, or the one this plugin put there.
    Set,
    /// Leave it: someone else set this group (the person), so it's their choice.
    Theirs(String),
}

fn group_step(now: Option<&str>, ours: Option<&str>, want: Option<&str>) -> GroupStep {
    match now {
        _ if same_group(now, want) => GroupStep::Keep,
        None => GroupStep::Set,
        Some(now) if same_group(ours, Some(now)) => GroupStep::Set,
        Some(now) => GroupStep::Theirs(now.to_string()),
    }
}

/// The group a project shows under in herdr: none for `Other`, which herdr's own "other" heading holds.
fn group_for(project: Option<&str>) -> Option<String> {
    project.filter(|p| !p.eq_ignore_ascii_case(ext::OTHER_PROJECT)).map(str::to_string)
}

/// What the plugin's status says while the events loop can't reach herdr.
const STOPPED_NOTE: &str = "herdr isn't running; its sessions will be listed when it starts";

fn session_id(s: &herdr::Session) -> String {
    s.session_id.clone().unwrap_or_else(|| unnamed_session_id(&s.pane))
}

fn session_info(s: &herdr::Session, machine: &str, picked: Option<String>) -> SessionInfo {
    let meta = SessionMeta {
        harness: Some(s.harness.clone()),
        address: Some(s.pane.clone()),
        named: Some(s.session_id.is_some()),
        workspace: s.workspace.clone(),
        tab: s.tab.clone(),
        order: Some(s.order),
        status: Some(s.status),
        status_changed_at: Some(s.status_changed_at),
        running: Some(true),
        open_url: s.tab.as_deref().map(|tab| herdr::open_url(machine, tab)),
        opens_in: Some("herdr".into()),
        chosen_project: picked.map(Some),
        ..Default::default()
    };
    SessionInfo {
        session_id: session_id(s),
        cwd: s.cwd.clone(),
        title: s.tab.clone(),
        updated_at: Some(s.status_changed_at),
        meta: Some(ext::meta_with(meta_key::SESSION, &meta)),
    }
}

impl Plugin {
    async fn settings(&self) -> Result<Arc<Settings>, RpcError> {
        self.settings.lock().await.clone().ok_or_else(|| RpcError::refused("initialize first"))
    }

    async fn snapshot(&self) -> Result<Vec<herdr::Session>, RpcError> {
        let s = self.settings().await?;
        let sessions = herdr::snapshot(&s.program, &s.claude_sessions, &mut *self.checked.lock().await)
            .await
            .map_err(|e| RpcError::refused(e.to_string()))?;
        let mut panes = self.panes.lock().await;
        panes.clear();
        for x in &sessions {
            panes.insert(x.pane.clone(), session_id(x));
        }
        Ok(sessions)
    }

    /// The pane a session ID names: `@<pane>`, or a named session's pane from the last snapshot (taking a fresh one
    /// when it isn't there).
    async fn pane_of(&self, session_id: &str) -> Result<String, RpcError> {
        if let Some(pane) = session_id.strip_prefix('@') {
            return Ok(pane.to_string());
        }
        let find =
            |panes: &HashMap<String, String>| panes.iter().find(|(_, s)| *s == session_id).map(|(p, _)| p.clone());
        if let Some(p) = find(&*self.panes.lock().await) {
            return Ok(p);
        }
        self.snapshot().await?;
        find(&*self.panes.lock().await).ok_or_else(|| not_running(session_id))
    }

    /// Note the groups herdr shows in a fresh snapshot, and answer each session's pick (`chosenProject`), in order.
    async fn note_groups(&self, sessions: &[herdr::Session]) -> Vec<Option<String>> {
        if !*self.groups.lock().await {
            return vec![None; sessions.len()];
        }
        let mut of = self.group_of.lock().await;
        of.retain(|pane, _| sessions.iter().any(|s| &s.pane == pane));
        sessions
            .iter()
            .map(|s| {
                let g = of.entry(s.pane.clone()).or_default();
                g.shown = s.group.clone();
                g.picked()
            })
            .collect()
    }

    /// Show a session under `project`'s group, as the node asks. Only a pane with no group, or the group this plugin
    /// put there, changes: a group someone else set (the person) is never replaced or removed, and goes back to the
    /// node as their pick. The pane's group is read fresh from herdr before any change.
    async fn show_group(&self, peer: &Peer, session_id: &str, project: Option<&str>) {
        if !*self.groups.lock().await {
            return;
        }
        let (Ok(s), Ok(pane)) = (self.settings().await, self.pane_of(session_id).await) else { return };
        let want = group_for(project);
        let (shown, ours) = {
            let mut of = self.group_of.lock().await;
            let g = of.entry(pane.clone()).or_default();
            g.sent = Some(want.clone());
            (g.shown.clone(), g.ours.clone())
        };
        if same_group(shown.as_deref(), want.as_deref()) && same_group(ours.as_deref(), want.as_deref()) {
            return;
        }
        let now = match herdr::pane_group(&s.program, &pane).await {
            Ok(now) => now,
            Err(e) => {
                tracing::warn!("reading {session_id}'s group in herdr: {e:#}");
                return;
            }
        };
        let step = group_step(now.as_deref(), ours.as_deref(), want.as_deref());
        if let GroupStep::Set = step
            && let Err(e) = herdr::set_group(&s.program, &pane, want.as_deref()).await
        {
            tracing::warn!("showing {session_id} under its project in herdr: {e:#}");
            return;
        }
        if let Some(g) = self.group_of.lock().await.get_mut(&pane) {
            match &step {
                GroupStep::Keep | GroupStep::Set => {
                    g.shown = want.clone();
                    g.ours = want;
                }
                GroupStep::Theirs(now) => g.shown = Some(now.clone()),
            }
        }
        if let GroupStep::Theirs(now) = step {
            let meta = SessionMeta { chosen_project: Some(Some(now)), ..Default::default() };
            update(peer, session_id, meta, None);
        }
    }

    async fn ensure_events(self: &Arc<Self>, peer: &Peer) {
        let mut started = self.events_started.lock().await;
        if !*started {
            *started = true;
            tokio::spawn(events(self.clone(), peer.clone()));
            tokio::spawn(report_status(self.clone(), peer.clone()));
        }
    }

    async fn set_herdr_up(&self, up: bool) {
        let mut known = self.herdr_up.lock().await;
        if *known != Some(up) {
            *known = Some(up);
            self.herdr_changed.notify_one();
        }
    }
}

/// herdr's own terminal stream: `herdr terminal session observe|control <pane>` speaks the terminal stream format.
fn terminal_command(program: &str, pane: &str, mode: ext::TerminalMode, cols: u16, rows: u16) -> ext::TerminalCommand {
    let (mode, input) = match mode {
        ext::TerminalMode::Observe => ("observe", false),
        ext::TerminalMode::Input => ("observe", true),
        ext::TerminalMode::Control => ("control", false),
    };
    let mut args: Vec<String> = vec!["terminal".into(), "session".into(), mode.into(), pane.into()];
    if input {
        args.push("--input".into());
    }
    args.extend(["--cols".into(), cols.max(20).to_string(), "--rows".into(), rows.max(5).to_string()]);
    ext::TerminalCommand { command: program.into(), args, ..Default::default() }
}

fn not_running(session_id: &str) -> RpcError {
    RpcError::not_here(format!("session {session_id} isn't running in herdr on this machine"))
}

fn failure(e: Failure) -> RpcError {
    match e {
        Failure::NotHere(m) => RpcError::not_here(m),
        Failure::Busy(m) => RpcError::new(fleetlayer_protocol::rpc::code::BUSY, m),
        Failure::Other(m) => RpcError::refused(m),
    }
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
                    .ok_or_else(|| RpcError::refused("fleetlayer-herdr runs under a Fleetlayer node"))?;
                let config: Config = serde_json::from_value(node.config.clone()).unwrap_or_default();
                let settings = Settings {
                    program: config.program.unwrap_or_else(|| "herdr".into()),
                    machine: config.machine.unwrap_or_else(|| node.machine.clone()),
                    stopped_is_fine: stopped_is_fine(config.server_stopped.as_deref()),
                    claude_sessions: herdr::claude_dir(&PathBuf::from(&node.home)).join("sessions"),
                };
                // Groups are only pane tokens, which any herdr with `report-metadata --token` keeps (builds that
                // draw them show headings; others just hold the token). One without it never gets one set.
                let settings_program = settings.program.clone();
                let groups = config.groups != Some(false) && herdr::takes_tokens(&settings.program).await;
                *plugin.groups.lock().await = groups;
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
                    own_messages: herdr::auto_continue_message(&PathBuf::from(&node.home)).into_iter().collect(),
                    groups,
                    harnesses: herdr::agent_kinds(&settings_program).await,
                    rename: true,
                };
                let meta = PluginMeta::new(Roles { session_manager: Some(role), ..Default::default() });
                answer(&InitializeResponse {
                    protocol_version: fleetlayer_protocol::ACP_PROTOCOL,
                    agent_capabilities: Capabilities {
                        meta: Some(ext::meta_with(meta_key::PLUGIN, &meta)),
                        ..Default::default()
                    },
                    agent_info: Some(Implementation {
                        name: "fleetlayer-herdr".into(),
                        title: Some("herdr".into()),
                        version: env!("CARGO_PKG_VERSION").into(),
                    }),
                    auth_methods: vec![],
                })
            }
            ext::method::PING => Ok(json!({})),
            ext::method::TERMINAL_COMMAND => {
                let r: ext::TerminalCommandRequest = params(p)?;
                let s = plugin.settings().await?;
                let pane = plugin.pane_of(&r.session_id).await?;
                answer(&terminal_command(&s.program, &pane, r.mode, r.cols, r.rows))
            }
            acp::method::SESSION_LIST => {
                // Follow herdr's events whatever this list finds: when herdr isn't up yet (the node started first,
                // as after a reboot), they're what tells the node to read the list again once it is. Without them
                // the node keeps the empty list and its sessions have no tab until the plugin restarts.
                plugin.ensure_events(peer).await;
                let sessions = match plugin.snapshot().await {
                    // The person quit herdr: no sessions, and nothing wrong.
                    Err(e) if herdr::server_not_running(&e.message) && plugin.settings().await?.stopped_is_fine => {
                        plugin.panes.lock().await.clear();
                        return answer(&ListSessionsResponse { sessions: vec![], next_cursor: None });
                    }
                    r => r?,
                };
                let machine = plugin.settings().await?.machine.clone();
                let picks = plugin.note_groups(&sessions).await;
                answer(&ListSessionsResponse {
                    sessions: sessions.iter().zip(picks).map(|(s, p)| session_info(s, &machine, p)).collect(),
                    next_cursor: None,
                })
            }
            acp::method::SESSION_CLOSE => {
                let r: SessionRef = params(p)?;
                let s = plugin.settings().await?;
                let pane = plugin.pane_of(&r.session_id).await?;
                let sessions = herdr::snapshot(&s.program, &s.claude_sessions, &mut *plugin.checked.lock().await)
                    .await
                    .map_err(|e| RpcError::refused(e.to_string()))?;
                let tab = sessions
                    .iter()
                    .find(|x| x.pane == pane)
                    .and_then(|x| x.tab_id.clone())
                    .ok_or_else(|| not_running(&r.session_id))?;
                herdr::close_tab(&s.program, &tab).await.map_err(failure)?;
                Ok(json!({}))
            }
            // A person's rename, allowed by the control plane and checked by the node (sc-12754).
            ext::method::SESSION_RENAME => {
                let r: Rename = params(p)?;
                if let Some(problem) = ext::rename_problem(&r.tab) {
                    return Err(RpcError::invalid_params(problem));
                }
                let s = plugin.settings().await?;
                let pane = plugin.pane_of(&r.session_id).await?;
                let sessions = herdr::snapshot(&s.program, &s.claude_sessions, &mut *plugin.checked.lock().await)
                    .await
                    .map_err(|e| RpcError::refused(e.to_string()))?;
                let tab = sessions
                    .iter()
                    .find(|x| x.pane == pane)
                    .and_then(|x| x.tab_id.clone())
                    .ok_or_else(|| not_running(&r.session_id))?;
                let tabs = herdr::tabs(&s.program).await.map_err(|e| RpcError::refused(e.to_string()))?;
                if let Some(why) = herdr::rename_refused(&tabs, &tab, &r.tab) {
                    return Err(RpcError::refused(why));
                }
                herdr::rename_tab(&s.program, &tab, &r.tab).await.map_err(failure)?;
                peer.notify(ext::method::SESSIONS_CHANGED, &json!({}));
                Ok(json!({"tab": r.tab}))
            }
            ext::method::SESSION_OPEN => {
                let open: OpenSession = params(p)?;
                let s = plugin.settings().await?;
                if !open.cwd.starts_with('/') {
                    return Err(RpcError::refused(format!("{} isn't an absolute directory", open.cwd)));
                }
                // Never a second tab of one name: the old one may revive its agent beside the new one (sc-8012).
                if let Ok(tabs) = herdr::tabs(&s.program).await
                    && let Some((why, data)) = herdr::name_taken(&tabs, &open.label)
                {
                    return Err(RpcError { data: Some(data), ..RpcError::refused(why) });
                }
                // A tab left open at a start-up screen is a session that may have started, which the caller can
                // open (sc-12519); the node names the tab. `screen` says which kind (sc-12890).
                let (pane, session_id) = herdr::create_tab(&s.program, &open).await.map_err(|e| {
                    let opened = e.message.contains("The tab is left open");
                    let mut r = RpcError::refused(e.message);
                    if opened {
                        let mut data = json!({"mayHaveArrived": true});
                        if let Some(screen) = e.screen {
                            data["screen"] = screen.into();
                        }
                        r.data = Some(data);
                    }
                    r
                })?;
                // The session is up either way: a prompt that doesn't go in is reported, not a failed open.
                let mut prompt_error = None;
                if let Some(text) = &open.prompt
                    && let Err(e) = herdr::prompt(&s.program, &pane, text).await
                {
                    prompt_error = Some(failure(e).message);
                }
                answer(&OpenedSession { address: pane, session_id, prompt_error })
            }
            ext::method::SESSION_KEYS => {
                let k: ext::SessionKeys = params(p)?;
                let s = plugin.settings().await?;
                let pane = plugin.pane_of(&k.session_id).await?;
                herdr::keys(&s.program, &pane, &k.steps).await.map_err(failure)?;
                Ok(json!({}))
            }
            ext::method::SESSION_SCREEN => {
                let id = p["sessionId"].as_str().ok_or_else(|| RpcError::invalid_params("sessionId"))?.to_string();
                let lines = p["lines"].as_u64().unwrap_or(60).clamp(1, 400);
                let s = plugin.settings().await?;
                let ansi = p["ansi"].as_bool().unwrap_or(false);
                let pane = plugin.pane_of(&id).await?;
                let text = herdr::screen(&s.program, &pane, lines, ansi).await.map_err(failure)?;
                Ok(json!({"text": text, "ansi": ansi}))
            }
            ext::method::SESSION_DELIVER => {
                let d: Deliver = params(p)?;
                let s = plugin.settings().await?;
                herdr::prompt(&s.program, &d.address, &d.text).await.map_err(failure)?;
                answer(&Delivered { via: Via::Typed })
            }
            _ => Err(RpcError::method_not_found(method)),
        }
    }

    async fn notification(&self, peer: &Peer, method: &str, p: Value) {
        if method == ext::method::SESSION_GROUP {
            let Ok(g) = serde_json::from_value::<ext::SessionGroup>(p) else { return };
            self.0.show_group(peer, &g.session_id, g.project.as_deref()).await;
            return;
        }
        if method == acp::method::SESSION_CANCEL {
            let Ok(r) = serde_json::from_value::<SessionRef>(p) else { return };
            let plugin = &self.0;
            let (Ok(s), Ok(pane)) = (plugin.settings().await, plugin.pane_of(&r.session_id).await) else { return };
            if let Err(e) = herdr::interrupt(&s.program, &pane).await {
                tracing::warn!("interrupting {}: {e:?}", r.session_id);
            }
        }
    }
}

// ---------------------------------------------------------------- events

/// `_fleetlayer.dev/session/rename`'s parameters.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Rename {
    session_id: String,
    tab: String,
}

/// Follow herdr's events for as long as the plugin runs, turning them into `session/update` and the session
/// notifications. When herdr isn't running, try again with backoff; when it refuses to stream (an older herdr), poll
/// `agent list` every few seconds and say when it changed.
async fn events(plugin: Arc<Plugin>, peer: Peer) {
    let mut backoff = Duration::from_secs(1);
    while !peer.is_closed() {
        let Ok(settings) = plugin.settings().await else { return };
        match herdr::Subscription::open(&settings.program).await {
            Ok(mut sub) => {
                backoff = Duration::from_secs(1);
                plugin.set_herdr_up(true).await;
                // Whatever happened while unsubscribed: have the node read everything again.
                peer.notify(ext::method::SESSIONS_CHANGED, &json!({}));
                while let Ok(Some(event)) = sub.next().await {
                    handle(&plugin, &peer, event).await;
                }
                peer.notify(ext::method::SESSIONS_CHANGED, &json!({}));
            }
            Err(SubscribeError::Refused(why)) => {
                tracing::warn!("herdr won't stream events ({why}); polling instead");
                plugin.set_herdr_up(true).await;
                poll(&plugin, &peer).await;
            }
            Err(SubscribeError::Unreachable(why)) => {
                tracing::debug!("herdr isn't reachable: {why}");
                plugin.set_herdr_up(false).await;
            }
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(Duration::from_secs(30));
    }
}

/// Say whether herdr is reached (`_fleetlayer.dev/plugin/status`) when that changes, and at least once a minute while
/// the plugin runs, so the node doesn't take its quiet for a stuck plugin. A stopped herdr is a note where
/// `server_stopped: note` (a laptop's quit herdr), a problem elsewhere; either way the node is told its sessions come
/// when herdr does, so an empty list doesn't look like a herdr with no agents.
async fn report_status(plugin: Arc<Plugin>, peer: Peer) {
    while !peer.is_closed() {
        let up = *plugin.herdr_up.lock().await;
        if let (Some(up), Ok(settings)) = (up, plugin.settings().await) {
            peer.notify(ext::method::PLUGIN_STATUS, &status_report(up, settings.stopped_is_fine));
        }
        let _ = tokio::time::timeout(Duration::from_secs(50), plugin.herdr_changed.notified()).await;
    }
}

fn status_report(up: bool, stopped_is_fine: bool) -> ext::PluginStatusReport {
    if up {
        return ext::PluginStatusReport { problem: None, detail: json!({"herdr": "running"}) };
    }
    ext::PluginStatusReport {
        problem: (!stopped_is_fine).then(|| STOPPED_NOTE.to_string()),
        detail: json!({"herdr": "stopped", "note": STOPPED_NOTE}),
    }
}

/// Poll until the snapshot fails (herdr went away), saying when it changed.
async fn poll(plugin: &Arc<Plugin>, peer: &Peer) {
    let mut last = None;
    while !peer.is_closed() {
        let Ok(now) = plugin.snapshot().await else { return };
        if last.as_ref() != Some(&now) {
            if last.is_some() {
                peer.notify(ext::method::SESSIONS_CHANGED, &json!({}));
            }
            last = Some(now);
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

fn update(peer: &Peer, session_id: &str, meta: SessionMeta, title: Option<String>) {
    fleetlayer_plugin::session_updated(peer, session_id, &meta, title);
}

fn ended(peer: &Peer, session_id: &str, how: How) {
    peer.notify(ext::method::SESSION_ENDED, &SessionEnded { session_id: session_id.into(), at: Timestamp::now(), how });
}

fn changed(peer: &Peer) {
    peer.notify(ext::method::SESSIONS_CHANGED, &json!({}));
}

/// The background Claude Code sessions in `ids`: herdr names one as a pane's agent when it was started from that pane,
/// and it isn't the session there (sc-9125). A job a session parked its conversation as is the one its pane shows, so
/// it isn't one of them (sc-9354).
async fn background(plugin: &Arc<Plugin>, ids: &[&str]) -> Vec<String> {
    let Ok(s) = plugin.settings().await else { return vec![] };
    if ids.iter().all(|id| id.starts_with('@')) {
        return vec![];
    }
    let regs = herdr::claude_registrations(&s.claude_sessions).await;
    ids.iter()
        .filter(|id| herdr::is_background(&regs, id) && !herdr::is_parked_job(&regs, id))
        .map(|id| id.to_string())
        .collect()
}

/// Whether `id`, which herdr now reports for `pane`, isn't the Claude Code session in the pane's foreground: a `claude`
/// an agent started from its own shell, which inherits the pane's `HERDR_PANE_ID` (sc-11054). The pane keeps its named
/// session rather than being renamed to it. Only a session the registry has counts: a new ID it doesn't have yet is
/// the pane's own session after `/clear` or a resume, which is renamed as before.
async fn stray(plugin: &Arc<Plugin>, pane: &str, id: &str) -> bool {
    let Ok(s) = plugin.settings().await else { return false };
    let regs = herdr::claude_registrations(&s.claude_sessions).await;
    if !herdr::is_registered(&regs, id) {
        return false;
    }
    let instead = herdr::shown_instead(&regs, &herdr::foreground_pids(&s.program, pane).await, id);
    plugin.checked.lock().await.insert(pane.to_string(), (id.to_string(), instead.clone()));
    instead.is_some()
}

/// The session a pane herdr names `id` shows: the job `id` parked its conversation as, if it did (sc-9354).
async fn shown(plugin: &Arc<Plugin>, id: Option<String>) -> Option<String> {
    let id = id?;
    if id.starts_with('@') {
        return Some(id);
    }
    let Ok(s) = plugin.settings().await else { return Some(id) };
    let regs = herdr::claude_registrations(&s.claude_sessions).await;
    Some(herdr::parked_job(&regs, &id).unwrap_or(id))
}

async fn handle(plugin: &Arc<Plugin>, peer: &Peer, event: Event) {
    match event {
        Event::Status { pane, status } => {
            let known = plugin.panes.lock().await.get(&pane).cloned();
            match known {
                Some(sid) => update(
                    peer,
                    &sid,
                    SessionMeta {
                        status: Some(status),
                        status_changed_at: Some(Timestamp::now()),
                        ..Default::default()
                    },
                    None,
                ),
                None => changed(peer),
            }
        }
        Event::TabClosed { sessions } => {
            // A background session herdr named for a pane goes on running: the pane's own session is ended when the
            // node reads the list again, below.
            let bg = background(plugin, &sessions.iter().map(String::as_str).collect::<Vec<_>>()).await;
            let mut panes = plugin.panes.lock().await;
            for sid in sessions.into_iter().filter(|s| !bg.contains(s)) {
                panes.retain(|_, s| *s != sid);
                ended(peer, &sid, How::TabClosed);
            }
            drop(panes);
            // And anything the event didn't name: the node reads the list again.
            changed(peer);
        }
        Event::AgentExited { pane, session, how } => {
            // A background session started from the pane ended, not the pane's own: the node reads the list again.
            if !background(plugin, &session.as_deref().into_iter().collect::<Vec<_>>()).await.is_empty() {
                changed(peer);
                return;
            }
            // Another session that reported from the pane ended (a `claude` an agent started from its shell, found
            // stray when it reported), not the pane's named session: the node reads the list again (sc-11054).
            let stray = match (pane.as_ref(), &session) {
                (Some(p), Some(s)) => {
                    plugin.checked.lock().await.get(p).is_some_and(|(r, instead)| r == s && instead.is_some())
                }
                _ => false,
            };
            let mut panes = plugin.panes.lock().await;
            let known = pane.as_ref().and_then(|p| panes.get(p).cloned());
            if let (Some(known), Some(s)) = (&known, &session)
                && !known.starts_with('@')
                && known != s
                && stray
            {
                drop(panes);
                changed(peer);
                return;
            }
            let sid = session.or(known);
            if let Some(p) = &pane {
                panes.remove(p);
            }
            match sid {
                Some(sid) => ended(peer, &sid, how),
                None => changed(peer),
            }
        }
        Event::Updated { pane, session, tab, cwd, status, group } => {
            let status = match status {
                Some(s) => (plugin.statuses.lock().await.insert(pane.clone(), s) != Some(s)).then_some(s),
                None => None,
            };
            // A background session started from the pane isn't the pane's session: the pane keeps the one it has.
            let session = shown(plugin, session).await;
            let bg = background(plugin, &session.as_deref().into_iter().collect::<Vec<_>>()).await;
            let mut session = session.filter(|s| !bg.contains(s));
            let known = plugin.panes.lock().await.get(&pane).cloned();
            if let (Some(old), Some(new)) = (&known, &session)
                && !old.starts_with('@')
                && old != new
                && stray(plugin, &pane, new).await
            {
                session = None;
            }
            let mut panes = plugin.panes.lock().await;
            let known = panes.get(&pane).cloned();
            let sid = match (known, session) {
                // An unnamed session got its harness's ID.
                (Some(old), Some(new)) if old != new => {
                    peer.notify(ext::method::SESSION_RENAMED, &SessionRenamed { from: old, to: new.clone() });
                    panes.insert(pane.clone(), new.clone());
                    new
                }
                (Some(old), _) => old,
                (None, _) => {
                    drop(panes);
                    changed(peer);
                    return;
                }
            };
            drop(panes);
            // A group picked from herdr's menu: the node keeps it as the person's choice.
            let mut picked = None;
            if let Some(shown) = group
                && *plugin.groups.lock().await
            {
                let mut of = plugin.group_of.lock().await;
                let g = of.entry(pane.clone()).or_default();
                g.shown = shown;
                picked = g.picked();
            }
            let meta = SessionMeta {
                tab: tab.clone(),
                named: Some(!sid.starts_with('@')),
                status,
                status_changed_at: status.map(|_| Timestamp::now()),
                chosen_project: picked.map(Some),
                ..Default::default()
            };
            update(peer, &sid, meta, tab);
            if cwd.is_some() {
                // ACP carries cwd only on list entries, so a moved session is re-read.
                changed(peer);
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
    fleetlayer_plugin::serve_stdio(Arc::new(Shared(Arc::new(Plugin::default())))).await;
}

#[cfg(test)]
mod tests {
    use super::{Group, group_for};

    #[test]
    fn a_group_the_plugin_didn_t_set_is_the_person_s_pick() {
        let g = |shown: Option<&str>, ours: Option<&str>, sent: Option<Option<&str>>| Group {
            shown: shown.map(str::to_string),
            ours: ours.map(str::to_string),
            sent: sent.map(|s| s.map(str::to_string)),
        };
        assert_eq!(g(Some("VisualCI"), None, None).picked(), None, "the node hasn't spoken for it yet");
        assert_eq!(g(Some("VisualCI"), Some("VisualCI"), Some(Some("VisualCI"))).picked(), None, "ours");
        assert_eq!(g(Some("visualci"), None, Some(Some("VisualCI"))).picked(), None, "herdr ignores case");
        let docspring = Some("DocSpring");
        assert_eq!(g(docspring, Some("VisualCI"), Some(Some("VisualCI"))).picked().as_deref(), docspring);
        assert_eq!(g(docspring, None, Some(None)).picked().as_deref(), docspring, "moved out of Other");
        assert_eq!(
            g(None, Some("VisualCI"), Some(Some("VisualCI"))).picked(),
            None,
            "no group: the project goes back on"
        );
        assert_eq!(group_for(Some("Other")), None, "Other is herdr's own ungrouped heading");
        assert_eq!(group_for(Some("VisualCI")).as_deref(), Some("VisualCI"));
    }

    #[test]
    fn the_plugin_never_replaces_or_removes_a_group_it_didn_t_set() {
        use super::{GroupStep::*, group_step};
        let quietdeck = Some("Fleetlayer + Quietdeck");
        // A node with no projects asks for no group: a group set by hand stays (sc-9141's bug on agents-triage).
        assert_eq!(group_step(quietdeck, None, None), Theirs("Fleetlayer + Quietdeck".into()));
        // A node with projects asks for another: the person's group still stays.
        assert_eq!(group_step(quietdeck, None, Some("VisualCI")), Theirs("Fleetlayer + Quietdeck".into()));
        assert_eq!(group_step(quietdeck, Some("VisualCI"), Some("VisualCI")), Theirs("Fleetlayer + Quietdeck".into()));
        // Its own group changes or goes; a pane with none gets one; one already right is kept.
        assert_eq!(group_step(Some("VisualCI"), Some("VisualCI"), Some("DocSpring")), Set);
        assert_eq!(group_step(Some("VisualCI"), Some("visualci"), None), Set);
        assert_eq!(group_step(None, None, Some("VisualCI")), Set);
        assert_eq!(group_step(None, Some("VisualCI"), None), Keep);
        assert_eq!(group_step(Some("visualci"), None, Some("VisualCI")), Keep);
    }

    #[test]
    fn a_stopped_herdr_is_a_note_on_a_mac_and_a_problem_on_a_server_by_default() {
        assert!(super::stopped_is_fine(Some("note")));
        assert!(!super::stopped_is_fine(Some("problem")));
        assert_eq!(super::stopped_is_fine(None), cfg!(target_os = "macos"));
    }

    use super::*;

    /// The node's side of the connection: it keeps the methods of the notifications the plugin sends.
    struct NodeSide(tokio::sync::mpsc::UnboundedSender<(String, Value)>);

    #[async_trait]
    impl Handler for NodeSide {
        async fn request(&self, _: &Peer, method: &str, _: Value) -> Result<Value, RpcError> {
            Err(RpcError::method_not_found(method))
        }
        async fn notification(&self, _: &Peer, method: &str, p: Value) {
            let _ = self.0.send((method.to_string(), p));
        }
    }

    /// Puts an executable script at `path`. A child process copies it into place (`install`): a script the test
    /// process wrote itself can fail to run with "Text file busy" when another test thread forks while its write
    /// descriptor is open (sc-11915).
    fn install_script(path: &std::path::Path, body: &str) {
        let src = path.with_extension("src");
        std::fs::write(&src, body).unwrap();
        assert!(
            std::process::Command::new("install").args(["-m", "755"]).arg(&src).arg(path).status().unwrap().success()
        );
    }

    /// A herdr that isn't running until `<dir>/up` exists, then answers on `<dir>/herdr.sock`.
    fn fake_herdr(dir: &std::path::Path) -> String {
        let script = dir.join("herdr");
        install_script(
            &script,
            r#"#!/bin/sh
d=$(dirname "$0")
if [ ! -e "$d/up" ]; then
  [ "$1 $2" = "status server" ] && { echo "status: not running"; exit 1; }
  echo "error: no herdr server is running (server_not_running)" >&2; exit 1
fi
case "$1 $2" in
  "status server") printf 'status: running\nsocket: %s\n' "$d/herdr.sock" ;;
  "agent list") echo '{"id":"x","result":{"agents":[]}}' ;;
  "tab list") echo '{"id":"x","result":{"tabs":[]}}' ;;
esac
"#,
        );
        script.to_string_lossy().into_owned()
    }

    #[tokio::test]
    async fn a_herdr_that_starts_after_the_plugin_has_the_node_read_its_sessions_again() {
        // After a reboot the node starts before herdr: its first list is empty, and herdr's arrival must say so.
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos();
        let dir = std::env::temp_dir().join(format!("flh-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let program = fake_herdr(&dir);

        let plugin = Arc::new(Plugin::default());
        *plugin.settings.lock().await = Some(Arc::new(Settings {
            program,
            machine: "mac".into(),
            stopped_is_fine: true,
            claude_sessions: dir.join("no-claude-sessions"),
        }));
        let (a, b) = tokio::io::duplex(1 << 16);
        let ((ar, aw), (br, bw)) = (tokio::io::split(a), tokio::io::split(b));
        let (_plugin_peer, _) = fleetlayer_plugin::connect(ar, aw, Arc::new(Shared(plugin)));
        let (tx, mut notes) = tokio::sync::mpsc::unbounded_channel();
        let (node, _) = fleetlayer_plugin::connect(br, bw, Arc::new(NodeSide(tx)));

        let list: ListSessionsResponse =
            node.request(acp::method::SESSION_LIST, &acp::ListSessionsRequest::default()).await.unwrap();
        assert!(list.sessions.is_empty(), "herdr isn't running yet: no sessions, and nothing wrong");
        let status = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let (m, p) = notes.recv().await.unwrap();
                if m == ext::method::PLUGIN_STATUS {
                    return p;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(status["problem"], Value::Null, "a laptop's stopped herdr is a note, not a problem");
        assert_eq!(status["detail"]["note"], STOPPED_NOTE, "the status says the sessions come when herdr does");

        // herdr starts.
        let listener = tokio::net::UnixListener::bind(dir.join("herdr.sock")).unwrap();
        std::fs::write(dir.join("up"), "").unwrap();
        let server = tokio::spawn(async move {
            use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
            let (stream, _) = listener.accept().await.unwrap();
            let (r, mut w) = stream.into_split();
            let mut lines = tokio::io::BufReader::new(r).lines();
            let req = lines.next_line().await.unwrap().unwrap();
            assert!(req.contains("events.subscribe"), "{req}");
            w.write_all(b"{\"id\":\"fleetlayer-herdr\",\"result\":{\"type\":\"subscription_started\"}}\n")
                .await
                .unwrap();
            // Hold the stream open, as herdr does.
            let _ = lines.next_line().await;
        });

        let heard = tokio::time::timeout(Duration::from_secs(15), async {
            while let Some((m, _)) = notes.recv().await {
                if m == ext::method::SESSIONS_CHANGED {
                    return true;
                }
            }
            false
        })
        .await;
        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(heard, Ok(true), "the node is told to read the sessions again once herdr is up");
    }

    #[tokio::test]
    async fn a_claude_started_from_an_agents_shell_doesnt_take_over_its_tab() {
        // On 7 December 2026 test sessions an agent started from its own shell inherited its pane's HERDR_PANE_ID:
        // herdr named them as the pane's agent, the node took the agent's session as renamed to them, and sends to it
        // failed (sc-11054).
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos();
        let dir = std::env::temp_dir().join(format!("flh-nested-{}-{nanos}", std::process::id()));
        let regs = dir.join("sessions");
        std::fs::create_dir_all(&regs).unwrap();
        std::fs::write(regs.join("100.json"), r#"{"pid":100,"sessionId":"agent-own","kind":"interactive"}"#).unwrap();
        std::fs::write(regs.join("200.json"), r#"{"pid":200,"sessionId":"scratch","kind":"interactive"}"#).unwrap();
        let script = dir.join("herdr");
        install_script(
            &script,
            r#"#!/bin/sh
d=$(dirname "$0")
case "$1 $2" in
  "agent list") echo '{"id":"x","result":{"agents":[{"agent":"claude","pane_id":"w1:p1","tab_id":"w1:t1",
    "agent_status":"working","agent_session":{"kind":"id","value":"scratch"}}]}}' ;;
  "tab list") echo '{"id":"x","result":{"tabs":[]}}' ;;
  "pane process-info") echo x >> "$d/asked"; echo '{"id":"x","result":{"process_info":{
    "foreground_process_group_id":100,"foreground_processes":[{"name":"claude","pid":100}]}}}' ;;
esac
"#,
        );
        let plugin = Arc::new(Plugin::default());
        *plugin.settings.lock().await = Some(Arc::new(Settings {
            program: script.to_string_lossy().into_owned(),
            machine: "vm".into(),
            stopped_is_fine: false,
            claude_sessions: regs,
        }));

        for _ in 0..3 {
            let listed = plugin.snapshot().await.unwrap();
            assert_eq!(listed[0].session_id.as_deref(), Some("agent-own"), "the tab is the agent's own session");
        }
        let asked = std::fs::read_to_string(dir.join("asked")).unwrap();
        assert_eq!(asked.lines().count(), 1, "the pane's foreground is asked once, not on every snapshot");

        let (a, b) = tokio::io::duplex(1 << 16);
        let ((ar, aw), (br, bw)) = (tokio::io::split(a), tokio::io::split(b));
        let (plugin_peer, _) = fleetlayer_plugin::connect(ar, aw, Arc::new(Shared(plugin.clone())));
        let (tx, mut notes) = tokio::sync::mpsc::unbounded_channel();
        let (_node, _) = fleetlayer_plugin::connect(br, bw, Arc::new(NodeSide(tx)));
        let updated = |session: &str| Event::Updated {
            pane: "w1:p1".into(),
            session: Some(session.into()),
            tab: None,
            cwd: None,
            status: None,
            group: None,
        };
        // The scratch session reports from the pane: the agent's session isn't renamed to it.
        handle(&plugin, &plugin_peer, updated("scratch")).await;
        // It exits: the agent's session hasn't ended, the node only reads the list again.
        let exited = How::AgentExited { final_status: None, terminal_closed: false };
        handle(
            &plugin,
            &plugin_peer,
            Event::AgentExited { pane: Some("w1:p1".into()), session: Some("scratch".into()), how: exited },
        )
        .await;
        // The agent's own session reports again, as itself.
        handle(&plugin, &plugin_peer, updated("agent-own")).await;
        let heard = |notes: &mut tokio::sync::mpsc::UnboundedReceiver<(String, Value)>| {
            let mut methods = vec![];
            while let Ok((m, p)) = notes.try_recv() {
                methods.push((m, p));
            }
            methods
        };
        tokio::time::sleep(Duration::from_millis(300)).await;
        let methods = heard(&mut notes);
        assert_eq!(plugin.panes.lock().await.get("w1:p1").map(String::as_str), Some("agent-own"));
        for (m, p) in &methods {
            assert_ne!(m, ext::method::SESSION_RENAMED, "{p}");
            assert_ne!(m, ext::method::SESSION_ENDED, "{p}");
        }
        assert!(methods.iter().any(|(m, _)| m == ext::method::SESSIONS_CHANGED), "{methods:?}");
        assert!(
            methods.iter().any(|(m, p)| m == acp::method::SESSION_UPDATE && p.to_string().contains("agent-own")),
            "{methods:?}"
        );

        // The agent's own session clears: herdr hears its new ID before Claude Code's registry has it. That's still
        // the pane's session, renamed as before.
        handle(&plugin, &plugin_peer, updated("cleared")).await;
        // And it exits under an ID newer still: the pane's session ended.
        let exited = How::AgentExited { final_status: None, terminal_closed: false };
        handle(
            &plugin,
            &plugin_peer,
            Event::AgentExited { pane: Some("w1:p1".into()), session: Some("newer".into()), how: exited },
        )
        .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let methods = heard(&mut notes);
        drop(plugin_peer);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(methods.iter().any(|(m, p)| m == ext::method::SESSION_RENAMED && p["to"] == "cleared"), "{methods:?}");
        assert!(
            methods.iter().any(|(m, p)| m == ext::method::SESSION_ENDED && p["sessionId"] == "newer"),
            "{methods:?}"
        );
    }

    #[test]
    fn a_stopped_herdr_is_a_note_on_a_laptop_and_a_problem_on_a_server() {
        let laptop = status_report(false, true);
        assert_eq!((laptop.problem, laptop.detail["note"].as_str()), (None, Some(STOPPED_NOTE)));
        assert_eq!(status_report(false, false).problem.as_deref(), Some(STOPPED_NOTE));
        let up = status_report(true, false);
        assert_eq!((up.problem, up.detail["herdr"].as_str()), (None, Some("running")));
    }

    #[test]
    fn terminals_stream_through_herdrs_own_terminal_session_command() {
        let c = terminal_command("/usr/local/bin/herdr", "w1:p4", ext::TerminalMode::Control, 100, 30);
        assert_eq!(c.command, "/usr/local/bin/herdr");
        assert_eq!(c.args, ["terminal", "session", "control", "w1:p4", "--cols", "100", "--rows", "30"]);
        let c = terminal_command("herdr", "w1:p1", ext::TerminalMode::Observe, 3, 1);
        assert_eq!(c.args[2], "observe");
        assert_eq!((c.args[5].as_str(), c.args[7].as_str()), ("20", "5"), "a usable minimum size");
        let c = terminal_command("herdr", "w1:p2", ext::TerminalMode::Input, 80, 24);
        assert_eq!(
            c.args,
            ["terminal", "session", "observe", "w1:p2", "--input", "--cols", "80", "--rows", "24"],
            "typing beside the person's window is an observer with input, which never resizes the pane"
        );
    }
}
