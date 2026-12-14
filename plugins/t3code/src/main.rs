//! fleetlayer-t3code: the Fleetlayer adapter for T3 Code, the agent GUI (https://github.com/pingdotgg/t3code). It
//! takes the session-manager role (`docs/protocol.md` section 4): lists T3 Code's threads that aren't settled as
//! sessions, with the status T3 Code keeps for each, follows their changes, sends them messages, starts, interrupts
//! and settles them. It talks to the running T3 Code server (the desktop app or `t3 serve`) through the `/mcp`
//! endpoint T3 Code offers outside agents, and never takes a thread over: the person keeps working in T3 Code's own
//! apps as before.
//!
//! A session's address is its T3 Code thread ID. A thread whose agent is Claude Code goes by Claude Code's own
//! session ID, found from the `T3CODE_THREAD_ID` T3 Code gives the agent's process during a turn and kept from then on
//! (T3 Code resumes the same Claude Code session at each turn). The Claude Code plugin leaves these sessions to this
//! one: a message through Claude Code's socket would be lost when T3 Code ends the process.
//!
//! Config (its section of the node's config, all optional):
//! - `t3_home`: T3 Code's home folder (default `$T3CODE_HOME`, or `~/.t3`).
//! - `t3`: the `t3` command it makes its pairing codes with (default `t3` on `PATH`, or `~/.local/bin/t3`).
//! - `access`: the ceiling of its sign-in, `full-access` (default) or `approval-required`. T3 Code's own default mode
//!   for new threads still applies; this only caps what a thread started from the fleet may run in.
//! - `claude_dir`: Claude Code's directory, where its session registry is (default `CLAUDE_CONFIG_DIR` or
//!   `~/.claude`).
//! - `state_dir`: where it keeps its sign-in (`token.json`), the names of the threads it started (`names.json`) and
//!   the threads' Claude Code sessions (`claude-sessions.json`) (default `~/.local/state/fleetlayer/t3code`).

mod t3;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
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
use fleetlayer_protocol::rpc::RpcError;
use jiff::Timestamp;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::t3::{Failure, T3, Thread};

/// How often the plugin looks at T3 Code: every 2 seconds while a thread runs or waits on a person or something just
/// changed, less often when all is quiet, and rarely while T3 Code isn't running.
const LOOK_BUSY: Duration = Duration::from_secs(2);
const LOOK_QUIET: Duration = Duration::from_secs(5);
const LOOK_NOT_RUNNING: Duration = Duration::from_secs(15);
const QUIET_AFTER: Duration = Duration::from_secs(30);
/// How often it reports how it's doing, at the least (`docs/protocol.md`: at least once a minute).
const REPORT_EVERY: Duration = Duration::from_secs(50);
/// How long a new thread has to be listed before its start answers with the thread alone.
const LISTED_WITHIN: Duration = Duration::from_secs(20);

#[derive(Debug, Default, Deserialize)]
struct Config {
    t3_home: Option<PathBuf>,
    t3: Option<PathBuf>,
    access: Option<String>,
    claude_dir: Option<PathBuf>,
    state_dir: Option<PathBuf>,
}

struct Settings {
    t3: T3,
    claude_dir: PathBuf,
    names: PathBuf,
    /// Each thread's Claude Code session, once seen (`claude-sessions.json`): T3 Code runs Claude Code only during a
    /// turn, so between turns there's no process to read it from, and the session keeps its ID.
    claude_ids: PathBuf,
}

/// A thread as the fleet sees it.
#[derive(Debug, Clone, PartialEq)]
struct Agent {
    thread: Thread,
    /// Claude Code's session ID for the thread's agent, when it's Claude Code and running.
    claude_session: Option<String>,
    /// The project's folder.
    cwd: String,
    tab: String,
}

#[derive(Debug, Default)]
struct Snapshot {
    running: bool,
    agents: Vec<Agent>,
}

struct Plugin {
    settings: Mutex<Option<Arc<Settings>>>,
    /// The tab name each thread this plugin started was given, by thread ID: its session keeps that name whatever
    /// title T3 Code gives the thread.
    names: Mutex<HashMap<String, String>>,
    claude_ids: Mutex<HashMap<String, String>>,
    known: Mutex<HashMap<String, Agent>>,
    watching: Mutex<bool>,
}

fn session_id(a: &Agent) -> String {
    a.claude_session.clone().unwrap_or_else(|| unnamed_session_id(&a.thread.thread_id))
}

fn changed_at(a: &Agent) -> Option<Timestamp> {
    a.thread.updated_at.as_deref().and_then(|t| t.parse().ok())
}

fn session_meta(a: &Agent) -> SessionMeta {
    SessionMeta {
        harness: t3::harness(a.thread.provider_instance_id.as_deref()),
        address: Some(a.thread.thread_id.clone()),
        named: Some(a.claude_session.is_some()),
        workspace: Some(a.cwd.clone()).filter(|c| !c.is_empty()),
        tab: Some(a.tab.clone()),
        status: Some(t3::status(&a.thread)),
        status_changed_at: changed_at(a),
        running: Some(true),
        open_url: a.thread.link.clone(),
        opens_in: Some("T3 Code".into()),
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

/// A thread's tab: the name it was started with from the fleet, else its title in T3 Code, else its short ID.
fn tab_name(t: &Thread, names: &HashMap<String, String>) -> String {
    if let Some(n) = names.get(&t.thread_id) {
        return n.clone();
    }
    let title = t.title.as_deref().map(str::trim).filter(|s| !s.is_empty());
    match title {
        Some(s) => s.chars().take(60).collect(),
        None => {
            let short: String = t.thread_id.rsplit(':').next().unwrap_or("").chars().take(8).collect();
            format!("t3 {short}")
        }
    }
}

fn failure(e: Failure) -> RpcError {
    match e {
        Failure::NotRunning(m) | Failure::NotHere(m) => RpcError::not_here(m),
        Failure::Other(m) => RpcError::refused(m),
    }
}

fn read_names(path: &Path) -> HashMap<String, String> {
    std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn write_names(path: &Path, names: &HashMap<String, String>) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(path, serde_json::to_vec_pretty(names).unwrap_or_default()) {
        tracing::warn!("keeping the threads' names in {}: {e}", path.display());
    }
}

// ---------------------------------------------------------------- Claude Code's sessions

/// The T3 Code thread a process runs for, from the variables T3 Code gives its agents: the thread
/// (`T3CODE_THREAD_ID`) and the home of the T3 Code that started it (`T3CODE_HOME`).
fn thread_in(environ: &[u8]) -> (Option<String>, Option<String>) {
    let (mut thread, mut home) = (None, None);
    for var in environ.split(|b| *b == 0) {
        let var = String::from_utf8_lossy(var);
        if let Some(v) = var.strip_prefix("T3CODE_THREAD_ID=") {
            thread = Some(v.to_string());
        } else if let Some(v) = var.strip_prefix("T3CODE_HOME=") {
            home = Some(v.to_string());
        }
    }
    (thread, home)
}

/// The thread a process runs for, if it's Claude Code started by the T3 Code at `home`. Linux reads `/proc`; macOS
/// `ps -E`, which shows the environment of the user's own processes.
fn thread_of(pid: u32, home: &Path) -> Option<String> {
    let (claude, environ) = if cfg!(target_os = "linux") {
        let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
        let argv0 = cmdline.split(|b| *b == 0).next().map(|a| String::from_utf8_lossy(a).into_owned());
        (argv0.is_some_and(|a| is_claude(&a)), std::fs::read(format!("/proc/{pid}/environ")).ok()?)
    } else {
        let out = std::process::Command::new("/bin/ps")
            .args(["-E", "-ww", "-o", "command=", "-p", &pid.to_string()])
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout).replace(' ', "\0");
        (text.split('\0').next().is_some_and(is_claude), text.into_bytes())
    };
    let (thread, its_home) = thread_in(&environ);
    let ours = its_home.is_none_or(|h| Path::new(&h) == home);
    (claude && ours).then_some(thread).flatten()
}

/// Whether T3 Code itself runs this Claude Code (`entrypoint: t3-code`), by the same rule the Claude Code plugin
/// leaves it out by. A `claude` the thread's agent starts (from its shell, or a terminal it opens) inherits the
/// thread's variables but registers as `cli`: it's a session of its own, never the thread.
fn t3_runs(r: &fleetlayer_plugin::claude::Registration) -> bool {
    r.entrypoint.as_deref() == Some("t3-code")
}

fn is_claude(argv0: &str) -> bool {
    argv0.rsplit('/').next() == Some("claude")
}

/// Claude Code's session for each thread whose agent is Claude Code, by thread ID.
async fn claude_sessions(claude_dir: &Path, home: &Path) -> HashMap<String, String> {
    let regs = fleetlayer_plugin::claude::registrations(&claude_dir.join("sessions")).await;
    let known: Vec<String> = regs.iter().map(|r| r.session_id.clone()).collect();
    let mut found = HashMap::new();
    for r in regs.iter().filter(|r| t3_runs(r)) {
        if let Some(thread) = thread_of(r.pid, home) {
            let shown = fleetlayer_plugin::claude::shown_session(
                &r.session_id,
                r.parked_job_id.as_deref(),
                known.iter().map(String::as_str),
            );
            found.insert(thread, shown.to_string());
        }
    }
    found
}

// ---------------------------------------------------------------- the plugin

impl Plugin {
    async fn settings(&self) -> Result<Arc<Settings>, RpcError> {
        self.settings.lock().await.clone().ok_or_else(|| RpcError::refused("initialize first"))
    }

    /// What T3 Code has now: its threads that aren't settled, each with its folder, tab and Claude Code session.
    async fn look(&self) -> Result<Snapshot, Failure> {
        let s = self.settings().await.map_err(|e| Failure::Other(e.message))?;
        if s.t3.origin().is_err() {
            return Ok(Snapshot::default());
        }
        let threads = match s.t3.threads().await {
            Ok(t) => t,
            Err(Failure::NotRunning(_)) => return Ok(Snapshot::default()),
            Err(e) => return Err(e),
        };
        let projects = t3::parse_projects(&s.t3.tool("t3_project_list", json!({"limit": 500})).await?);
        let claude = {
            let mut ids = self.claude_ids.lock().await;
            let seen = claude_sessions(&s.claude_dir, &s.t3.home).await;
            if seen.iter().any(|(t, c)| ids.get(t) != Some(c)) {
                ids.extend(seen);
                // Only the threads T3 Code still has: a deleted thread's session is forgotten.
                ids.retain(|t, _| threads.iter().any(|th| &th.thread_id == t));
                write_names(&s.claude_ids, &ids);
            }
            ids.clone()
        };
        let names = self.names.lock().await.clone();
        let agents: Vec<Agent> = threads
            .into_iter()
            .filter(|t| !t.settled)
            .map(|t| Agent {
                claude_session: claude.get(&t.thread_id).cloned(),
                cwd: projects
                    .iter()
                    .find(|p| Some(&p.id) == t.project_id.as_ref())
                    .map(|p| p.workspace_root.clone())
                    .unwrap_or_default(),
                tab: tab_name(&t, &names),
                thread: t,
            })
            .collect();
        *self.known.lock().await = agents.iter().map(|a| (a.thread.thread_id.clone(), a.clone())).collect();
        Ok(Snapshot { running: true, agents })
    }

    /// The thread behind a session ID (Claude Code's, or `@<thread>`), from a fresh look when it isn't known yet.
    async fn locate(&self, wanted: &str) -> Result<Agent, RpcError> {
        let find = |known: &HashMap<String, Agent>| {
            known.values().find(|a| session_id(a) == wanted || a.thread.thread_id == wanted).cloned()
        };
        if let Some(a) = find(&*self.known.lock().await) {
            return Ok(a);
        }
        self.look().await.map_err(failure)?;
        find(&*self.known.lock().await)
            .ok_or_else(|| RpcError::not_here(format!("session {wanted} isn't a thread in T3 Code on this machine")))
    }

    async fn ensure_watching(self: &Arc<Self>, peer: &Peer) {
        let mut w = self.watching.lock().await;
        if !*w {
            *w = true;
            tokio::spawn(watch(self.clone(), peer.clone()));
        }
    }

    /// Start a thread in T3 Code for a session the fleet opens.
    async fn open(&self, open: &OpenSession) -> Result<OpenedSession, RpcError> {
        let s = self.settings().await?;
        if !open.cwd.starts_with('/') {
            return Err(RpcError::refused(format!("{} isn't an absolute directory", open.cwd)));
        }
        // T3 Code needs a first message to start a thread: a start with no prompt is refused.
        let Some(prompt) = open.prompt.as_deref().filter(|p| !p.trim().is_empty()) else {
            return Err(RpcError::refused("T3 Code starts a thread with its first message: give the session a prompt"));
        };
        // Another agent's plugin makes its threads itself (Codex's daemon) before the manager is asked: only Claude
        // Code starts in T3 Code from the fleet for now.
        if open.harness != "claude" {
            return Err(RpcError::refused(format!(
                "only Claude Code starts in T3 Code from the fleet for now, not {}: start it in T3 Code",
                open.harness
            )));
        }
        let instance = t3::instance_for(&open.harness).unwrap_or("claudeAgent");
        let model = match model_arg(&open.args).map_err(RpcError::refused)? {
            Some(m) => m,
            None => first_model(&s.t3, instance).await.map_err(failure)?,
        };
        let project = s.t3.project_for(&open.cwd).await.map_err(failure)?;
        let request = format!("fleetlayer-open-{}", jiff::Timestamp::now().as_millisecond());
        let mut args = json!({
            "projectId": project,
            "modelSelection": {"instanceId": instance, "model": model},
            "clientRequestId": request,
        });
        if !open.label.is_empty() {
            args["title"] = json!(open.label);
        }
        args["message"] = json!(prompt);
        let launched = s.t3.tool("t3_thread_launch", args).await.map_err(failure)?;
        let thread =
            launched["threadId"].as_str().ok_or_else(|| RpcError::refused("T3 Code started no thread"))?.to_string();
        if !open.label.is_empty() {
            let mut names = self.names.lock().await;
            names.insert(thread.clone(), open.label.clone());
            write_names(&s.names, &names);
        }
        // Its Claude Code session shows once the agent has started.
        let deadline = tokio::time::Instant::now() + LISTED_WITHIN;
        let mut session_id = None;
        while tokio::time::Instant::now() < deadline {
            if let Ok(snap) = self.look().await
                && let Some(a) = snap.agents.iter().find(|a| a.thread.thread_id == thread)
                && (a.claude_session.is_some()
                    || t3::harness(a.thread.provider_instance_id.as_deref()).as_deref() != Some("claude"))
            {
                session_id = a.claude_session.clone();
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        Ok(OpenedSession { address: thread, session_id, prompt_error: None })
    }
}

/// The model a start names, from the arguments the node gives the agent. T3 Code runs the agent itself, in its own
/// mode and on its own accounts: the tab's name (`--name`), Fleetlayer's MCP server (`--mcp-config`), a permission
/// mode and an effort are the node's for a terminal and go unused. Anything else (a tool list, a system prompt) T3 Code
/// can't take, so the start is refused rather than run without it.
fn model_arg(args: &[String]) -> Result<Option<String>, String> {
    let mut model = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let (flag, inline) = match a.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f, Some(v.to_string())),
            _ => (a.as_str(), None),
        };
        // A flag's value, never the next flag: `--name --model x` mustn't swallow the second.
        let mut value = || match inline.clone().or_else(|| it.next().cloned()) {
            Some(v) if !v.is_empty() && !v.starts_with('-') => Ok(v),
            _ => Err(format!("{flag} has no value of its own")),
        };
        match flag {
            "--dangerously-skip-permissions" | "--allow-dangerously-skip-permissions" => {}
            "--name" | "-n" | "--mcp-config" | "--permission-mode" | "--effort" => {
                value()?;
            }
            "--model" => model = Some(value()?),
            other => {
                return Err(format!(
                    "T3 Code runs the agent with its own settings and takes only a model from the fleet, not {other} \
                     (from node.yaml's arguments for the agent or the preset's)"
                ));
            }
        }
    }
    Ok(model)
}

/// The first model T3 Code lists for a provider instance: its default when the start names none.
async fn first_model(t3: &T3, instance: &str) -> Result<String, Failure> {
    let caps = t3.tool("orchestrator_capabilities", json!({})).await?;
    caps["providers"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| p["providerInstanceId"] == instance)
        .and_then(|p| p["models"][0]["id"].as_str())
        .map(str::to_string)
        .ok_or_else(|| Failure::Other(format!("T3 Code has no {instance} provider set up")))
}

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
                    .ok_or_else(|| RpcError::refused("fleetlayer-t3code runs under a Fleetlayer node"))?;
                let config: Config = serde_json::from_value(node.config.clone()).unwrap_or_default();
                let home = PathBuf::from(&node.home);
                let expand = |p: PathBuf| match p.strip_prefix("~") {
                    Ok(rest) => home.join(rest),
                    Err(_) => p,
                };
                let access = config.access.unwrap_or_else(|| "full-access".into());
                if !matches!(access.as_str(), "full-access" | "approval-required") {
                    return Err(RpcError::refused(format!("access is full-access or approval-required, not {access}")));
                }
                let state = config.state_dir.map(expand).unwrap_or_else(|| home.join(".local/state/fleetlayer/t3code"));
                let t3_home = config.t3_home.map(expand).unwrap_or_else(|| t3::t3_home(&home));
                let program = config.t3.map(expand).unwrap_or_else(|| t3::t3_program(&home));
                let settings = Settings {
                    t3: T3::new(t3_home, program, state.clone(), access),
                    claude_dir: config.claude_dir.map(expand).unwrap_or_else(|| {
                        std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).unwrap_or_else(|| home.join(".claude"))
                    }),
                    names: state.join("names.json"),
                    claude_ids: state.join("claude-sessions.json"),
                };
                *plugin.names.lock().await = read_names(&settings.names);
                *plugin.claude_ids.lock().await = read_names(&settings.claude_ids);
                *plugin.settings.lock().await = Some(Arc::new(settings));
                let role = SessionManagerRole {
                    open: true,
                    close: true,
                    interrupt: true,
                    deliver: true,
                    events: true,
                    terminal: false,
                    chat: false,
                    keys: false,
                    own_messages: vec![],
                    groups: false,
                    rename: false,
                    harnesses: vec![],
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
                        name: "fleetlayer-t3code".into(),
                        title: Some("T3 Code".into()),
                        version: env!("CARGO_PKG_VERSION").into(),
                    }),
                    auth_methods: vec![],
                })
            }
            ext::method::PING => Ok(json!({})),
            acp::method::SESSION_LIST => {
                let snap = plugin.look().await.map_err(failure)?;
                answer(&ListSessionsResponse {
                    sessions: snap.agents.iter().map(session_info).collect(),
                    next_cursor: None,
                })
            }
            acp::method::SESSION_CLOSE => {
                // Settled, the way T3 Code's own "done" works: it leaves the fleet and stays in T3 Code's history.
                let r: SessionRef = params(p)?;
                let s = plugin.settings().await?;
                let a = plugin.locate(&r.session_id).await?;
                let id = &a.thread.thread_id;
                if t3::status(&a.thread) == Status::Working {
                    s.t3.tool("t3_thread_interrupt", json!({"threadId": id, "stop": true})).await.map_err(failure)?;
                }
                s.t3.tool("t3_thread_organize", json!({"threadId": id, "action": "settle"})).await.map_err(failure)?;
                Ok(json!({}))
            }
            ext::method::SESSION_OPEN => {
                let open: OpenSession = params(p)?;
                answer(&plugin.open(&open).await?)
            }
            ext::method::SESSION_DELIVER => {
                let d: Deliver = params(p)?;
                let s = plugin.settings().await?;
                let a = plugin.locate(&d.address).await?;
                // `auto` is what T3 Code's composer does: a message to a busy thread waits for its turn to end.
                s.t3.tool(
                    "t3_thread_send",
                    json!({"threadId": a.thread.thread_id, "message": d.text, "mode": "auto", "clientRequestId": d.delivery_id}),
                )
                .await
                .map_err(failure)?;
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
            if let Err(e) = s.t3.tool("t3_thread_interrupt", json!({"threadId": a.thread.thread_id})).await {
                tracing::warn!("interrupting {}: {}", r.session_id, e.message());
            }
        }
    }
}

// ---------------------------------------------------------------- watching

#[derive(Debug, Default, PartialEq)]
struct Changes {
    updated: Vec<(String, Agent)>,
    renamed: Vec<(String, String)>,
    ended: Vec<String>,
    relist: bool,
}

fn diff(before: &HashMap<String, Agent>, now: &[Agent]) -> Changes {
    let mut c = Changes::default();
    for a in now {
        match before.get(&a.thread.thread_id) {
            None => c.relist = true,
            Some(old) => {
                if session_id(old) != session_id(a) && a.claude_session.is_some() {
                    c.renamed.push((session_id(old), session_id(a)));
                }
                if old.tab != a.tab
                    || old.thread.provider_instance_id != a.thread.provider_instance_id
                    || old.cwd != a.cwd
                {
                    c.relist = true;
                }
                if t3::status(&old.thread) != t3::status(&a.thread) {
                    c.updated.push((session_id(a), a.clone()));
                }
            }
        }
    }
    for (thread, old) in before {
        if !now.iter().any(|a| &a.thread.thread_id == thread) {
            c.ended.push(session_id(old));
            c.relist = true;
        }
    }
    c.ended.sort();
    c
}

/// Look at T3 Code every couple of seconds for as long as the plugin runs, telling the node what changed, and report
/// how the plugin is doing. The first look tells the node too: its own first read may have come before T3 Code
/// answered.
async fn watch(plugin: Arc<Plugin>, peer: Peer) {
    let mut last_report: Option<(PluginStatusReport, tokio::time::Instant)> = None;
    let mut last_change = tokio::time::Instant::now();
    let mut before: HashMap<String, Agent> = HashMap::new();
    let mut was_running = false;
    let mut first = true;
    while !peer.is_closed() {
        let looked = plugin.look().await;
        if let Ok(snap) = &looked
            && (snap.running != was_running || first)
        {
            was_running = snap.running;
            first = false;
            peer.notify(ext::method::SESSIONS_CHANGED, &json!({}));
            last_change = tokio::time::Instant::now();
        }
        if let Some(snap) = looked.as_ref().ok().filter(|s| s.running) {
            let c = diff(&before, &snap.agents);
            before = snap.agents.iter().map(|a| (a.thread.thread_id.clone(), a.clone())).collect();
            for (from, to) in &c.renamed {
                peer.notify(ext::method::SESSION_RENAMED, &SessionRenamed { from: from.clone(), to: to.clone() });
            }
            for (sid, a) in &c.updated {
                fleetlayer_plugin::session_updated(&peer, sid, &session_meta(a), None);
            }
            for sid in &c.ended {
                // Settled or archived in T3 Code (or from the fleet): the thread itself is kept there.
                let ended = SessionEnded { session_id: sid.clone(), at: Timestamp::now(), how: How::TabClosed };
                peer.notify(ext::method::SESSION_ENDED, &ended);
            }
            if c.relist {
                peer.notify(ext::method::SESSIONS_CHANGED, &json!({}));
            }
            if c != Changes::default() {
                last_change = tokio::time::Instant::now();
            }
        }
        let report = health(&looked);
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

fn next_look(looked: &Result<Snapshot, Failure>, since_change: Duration) -> Duration {
    match looked {
        Ok(snap) if !snap.running => LOOK_NOT_RUNNING,
        Ok(snap)
            if since_change < QUIET_AFTER
                || snap.agents.iter().any(|a| matches!(t3::status(&a.thread), Status::Working | Status::Blocked)) =>
        {
            LOOK_BUSY
        }
        _ => LOOK_QUIET,
    }
}

/// How the plugin is doing. T3 Code not running isn't a problem (a laptop's T3 Code is often closed); a running one
/// the plugin can't sign in to or read is.
fn health(looked: &Result<Snapshot, Failure>) -> PluginStatusReport {
    match looked {
        Ok(snap) => PluginStatusReport {
            problem: None,
            detail: json!({
                "t3code": if snap.running { "running" } else { "not running" },
                "threads": snap.agents.len(),
            }),
        },
        Err(e) => PluginStatusReport {
            problem: Some(format!("can't read T3 Code's threads: {}", e.message())),
            detail: json!({"t3code": "running"}),
        },
    }
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_env_filter(tracing_subscriber::EnvFilter::from_env("FLEETLAYER_LOG"))
        .init();
    let plugin = Plugin {
        settings: Mutex::new(None),
        names: Mutex::new(HashMap::new()),
        claude_ids: Mutex::new(HashMap::new()),
        known: Mutex::new(HashMap::new()),
        watching: Mutex::new(false),
    };
    fleetlayer_plugin::serve_stdio(Arc::new(Shared(Arc::new(plugin)))).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(id: &str, status: &str, claude: Option<&str>) -> Agent {
        Agent {
            thread: Thread {
                thread_id: id.into(),
                project_id: None,
                title: Some("probe one".into()),
                status: status.into(),
                waiting_for_input: false,
                provider_instance_id: Some("claudeAgent".into()),
                model: None,
                settled: false,
                link: None,
                parent_thread_id: None,
                updated_at: None,
            },
            claude_session: claude.map(str::to_string),
            cwd: "/work/demo".into(),
            tab: "probe one".into(),
        }
    }

    #[test]
    fn a_thread_goes_by_its_claude_session_once_the_agent_runs() {
        let before = agent("mcp:launch:a", "preparing", None);
        assert_eq!(session_id(&before), "@mcp:launch:a");
        let now = agent("mcp:launch:a", "running", Some("99f19756"));
        assert_eq!(session_id(&now), "99f19756");
        let c = diff(&HashMap::from([("mcp:launch:a".to_string(), before)]), std::slice::from_ref(&now));
        assert_eq!(c.renamed, vec![("@mcp:launch:a".to_string(), "99f19756".to_string())]);
        assert!(c.updated.is_empty(), "preparing and running are both working: the rename is all that changed");
    }

    #[test]
    fn a_settled_thread_ends_its_session() {
        let a = agent("t1", "completed", Some("s1"));
        let c = diff(&HashMap::from([("t1".to_string(), a)]), &[]);
        assert_eq!(c.ended, vec!["s1".to_string()]);
        assert!(c.relist);
    }

    #[test]
    fn tabs_keep_the_name_they_were_started_with() {
        let a = agent("t1", "running", None);
        assert_eq!(tab_name(&a.thread, &HashMap::new()), "probe one");
        assert_eq!(tab_name(&a.thread, &HashMap::from([("t1".into(), "api review".into())])), "api review");
        let mut untitled = a.thread.clone();
        untitled.title = None;
        untitled.thread_id = "mcp:launch:a5da377e0a".into();
        assert_eq!(tab_name(&untitled, &HashMap::new()), "t3 a5da377e");
    }

    #[test]
    fn the_agents_thread_comes_from_its_environment() {
        let env = b"PATH=/bin\0T3CODE_HOME=/home/a/.t3\0T3CODE_THREAD_ID=mcp:launch:x\0";
        assert_eq!(thread_in(env), (Some("mcp:launch:x".into()), Some("/home/a/.t3".into())));
        assert_eq!(thread_in(b"PATH=/bin\0"), (None, None));
    }

    #[test]
    fn only_the_claude_code_t3_runs_is_the_threads() {
        let reg = |entrypoint: Option<&str>| -> fleetlayer_plugin::claude::Registration {
            serde_json::from_value(json!({"pid": 1, "sessionId": "s", "entrypoint": entrypoint})).unwrap()
        };
        assert!(t3_runs(&reg(Some("t3-code"))));
        assert!(!t3_runs(&reg(Some("cli"))), "a claude the thread's agent started from its shell");
        assert!(!t3_runs(&reg(None)));
    }

    #[test]
    fn a_start_takes_a_model_and_nothing_else() {
        assert_eq!(model_arg(&[]).unwrap(), None);
        assert_eq!(
            model_arg(&["--model".into(), "claude-haiku-5-5".into()]).unwrap().as_deref(),
            Some("claude-haiku-5-5")
        );
        assert_eq!(model_arg(&["--model=x".into()]).unwrap().as_deref(), Some("x"));
        let node =
            ["--dangerously-skip-permissions", "--name", "api review", "--mcp-config", "{}", "--permission-mode=auto"];
        assert_eq!(model_arg(&node.map(String::from)).unwrap(), None, "the node's own arguments go unused");
        assert!(model_arg(&["--disallowedTools".into(), "Bash".into()]).unwrap_err().contains("not --disallowedTools"));
        assert!(model_arg(&["--name".into(), "--model".into(), "x".into()]).is_err());
    }
}
