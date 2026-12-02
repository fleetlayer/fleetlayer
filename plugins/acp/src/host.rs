//! `fleetlayer-acp serve`: the host. A per-user service (systemd `--user`, a LaunchAgent) that runs each session's
//! agent, holds its stdio, writes its transcript and keeps its queue. It outlives the node: a node restarting (every
//! rollout) only makes the plugin reconnect, and no turn is cut.
//!
//! - One agent process per session, started in the session's folder with the agent's own arguments.
//! - Everything is decided by the node before it reaches the host (who may start, say, answer, stop): the host takes
//!   requests only from its own socket, `0600` in a `0700` folder, so only its user (the node's) can reach it.
//! - What it knows of its sessions is kept in `sessions.json`, so after a restart (a reboot, a new binary) each live
//!   session whose agent can load it again is loaded and carries on idle; one that can't, ends.
//! - When its binary is replaced (a release), it moves to the new one once no turn runs and no prompt waits, and only
//!   when every live session can be loaded again. Meanwhile `hello` says since when it waits.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use fleetlayer_plugin::{Handler, Peer, answer, params};
use fleetlayer_protocol::rpc::{RpcError, code};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use crate::agent::{self, Agent, Event};
use crate::transcript::Recorder;
use crate::wire::{self, AgentSpec, Ended, HostInfo, LastStart, Permission, Queued, SessionView, State, method};

/// How many message IDs each session remembers, so a retry of the same message is taken once.
const SEEN_IDS: usize = 200;

/// What `sessions.json` keeps of a session.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    session_id: String,
    agent: AgentSpec,
    cwd: String,
    label: String,
    #[serde(default)]
    mcp: Option<fleetlayer_protocol::ext::McpServer>,
    loadable: bool,
    /// A turn ran when this was written.
    #[serde(default)]
    turn_running: bool,
    #[serde(default)]
    ended: Option<Ended>,
}

struct Sess {
    stored: Stored,
    agent: Option<Agent>,
    state: State,
    changed_at: Timestamp,
    /// The prompt it waits on, and where its answer goes.
    permission: Option<(Permission, oneshot::Sender<Value>)>,
    queue: VecDeque<Queued>,
    /// A turn is running (a `session/prompt` waits for its answer).
    turn: bool,
    turn_from: Option<String>,
    /// Stop the running turn, then send what's queued (Send now).
    send_after_cancel: bool,
    recorder: Recorder,
    /// The agent is replaying a loaded session's history: already in the transcript, so not written again.
    replaying: bool,
    seen: VecDeque<String>,
}

impl Sess {
    fn view(&self) -> SessionView {
        SessionView {
            session_id: self.stored.session_id.clone(),
            agent: self.stored.agent.name.clone(),
            label: self.stored.label.clone(),
            cwd: self.stored.cwd.clone(),
            state: self.state,
            state_changed_at: self.changed_at,
            permission: self.permission.as_ref().map(|(p, _)| p.clone()),
            queue: self.queue.iter().cloned().collect(),
            transcript: self.recorder.path().to_string_lossy().into_owned(),
            loadable: self.stored.loadable,
            turn_from: self.turn_from.clone(),
            ended: self.stored.ended.clone(),
        }
    }

    fn set(&mut self, state: State) {
        if self.state != state {
            self.state = state;
            self.changed_at = Timestamp::now();
        }
    }
}

pub struct Host {
    dir: PathBuf,
    started_at: Timestamp,
    sessions: Mutex<HashMap<String, Sess>>,
    plugins: Mutex<Vec<Peer>>,
    last_start: Mutex<Option<LastStart>>,
    upgrade_waiting_since: Mutex<Option<Timestamp>>,
    /// The host is exiting: its agents' ends aren't the sessions' (they're loaded again when it starts).
    stopping: std::sync::atomic::AtomicBool,
}

fn gone(id: &str) -> RpcError {
    RpcError::not_here(format!("no running session {id} here"))
}

impl Host {
    fn changed(&self) {
        let mut plugins = self.plugins.lock().expect("plugins");
        plugins.retain(|p| !p.is_closed());
        for p in plugins.iter() {
            p.notify(method::CHANGED, &json!({}));
        }
    }

    fn save(&self) {
        let stored: Vec<Stored> = self
            .sessions
            .lock()
            .expect("sessions")
            .values()
            .map(|s| Stored { turn_running: s.turn, ..s.stored.clone() })
            .collect();
        let path = self.dir.join("sessions.json");
        let tmp = self.dir.join("sessions.json.tmp");
        let written = serde_json::to_vec_pretty(&stored)
            .map_err(std::io::Error::other)
            .and_then(|b| std::fs::write(&tmp, b))
            .and_then(|()| std::fs::rename(&tmp, &path));
        if let Err(e) = written {
            tracing::warn!("saving sessions.json: {e}");
        }
    }

    fn info(&self) -> HostInfo {
        let alive = self.sessions.lock().expect("sessions").values().filter(|s| s.agent.is_some()).count();
        HostInfo {
            version: env!("CARGO_PKG_VERSION").into(),
            pid: std::process::id(),
            started_at: self.started_at,
            alive,
            last_start: self.last_start.lock().expect("last_start").clone(),
            upgrade_waiting_since: *self.upgrade_waiting_since.lock().expect("upgrade"),
        }
    }

    /// Start an agent for a new session, or to load a stored one.
    async fn start(self: &Arc<Self>, req: wire::Start, notice: Option<&str>) -> Result<String, String> {
        let r = self.start_inner(&req, notice).await;
        *self.last_start.lock().expect("last_start") =
            Some(LastStart { at: Timestamp::now(), error: r.as_ref().err().cloned() });
        match &r {
            Ok(id) => tracing::info!(session = %id, agent = %req.agent.name, cwd = %req.cwd, "started an agent"),
            Err(e) => tracing::warn!(agent = %req.agent.name, cwd = %req.cwd, "couldn't start an agent: {e}"),
        }
        r
    }

    async fn start_inner(self: &Arc<Self>, req: &wire::Start, notice: Option<&str>) -> Result<String, String> {
        if let Some(id) = &req.resume {
            let running = self.sessions.lock().expect("sessions").get(id).is_some_and(|s| s.agent.is_some());
            if running {
                return Err(format!("session {id} is already running"));
            }
        }
        let logs = self.dir.join("logs");
        std::fs::create_dir_all(&logs).map_err(|e| e.to_string())?;
        let log_path = logs.join(format!(
            "{}-{}.log",
            Timestamp::now().strftime("%Y%m%dT%H%M%S"),
            req.agent.name.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "_")
        ));
        let log = std::fs::File::create(&log_path).map_err(|e| e.to_string())?;
        let (tx, rx) = mpsc::unbounded_channel();
        let (mut ag, _init) = agent::spawn(&req.agent, &req.cwd, log, tx).await?;
        let pid = ag.pid;
        let mcp = agent::mcp_servers(req.mcp.as_ref());
        let transcripts = self.dir.join("transcripts");
        std::fs::create_dir_all(&transcripts).map_err(|e| e.to_string())?;
        let id = match &req.resume {
            Some(id) => {
                // The agent replays the session's history as updates first: it's in the transcript already.
                let recorder = Recorder::new(&transcripts, id);
                self.insert(id, req, ag.loadable, recorder, true);
                let loaded = ag.load_session(id, &req.cwd, mcp).await;
                if let Err(e) = loaded {
                    if let Some(s) = self.sessions.lock().expect("sessions").get_mut(id) {
                        s.replaying = false;
                    }
                    self.end(id, "it couldn't be loaded again");
                    return Err(e);
                }
                id.clone()
            }
            None => {
                let id = ag.new_session(&req.cwd, mcp).await?;
                if id.is_empty() || id.contains(['/', '\\']) || id.starts_with('.') {
                    return Err(format!("the agent named its session {id:?}, which can't name a file"));
                }
                self.insert(&id, req, ag.loadable, Recorder::new(&transcripts, &id), false);
                id
            }
        };
        if let Some(mode) = &req.agent.mode
            && let Err(e) = ag.set_mode(&id, mode).await
        {
            tracing::warn!(session = %id, "setting the agent's mode {mode}: {e}");
        }
        {
            let mut sessions = self.sessions.lock().expect("sessions");
            if let Some(s) = sessions.get_mut(&id) {
                s.replaying = false;
                if let Some(n) = notice {
                    s.recorder.notice(n);
                }
                s.agent = Some(ag);
                s.stored.ended = None;
                s.set(State::Idle);
            }
        }
        tokio::spawn(self.clone().follow(id.clone(), pid, rx));
        self.save();
        self.changed();
        Ok(id)
    }

    fn insert(&self, id: &str, req: &wire::Start, loadable: bool, recorder: Recorder, replaying: bool) {
        let mut sessions = self.sessions.lock().expect("sessions");
        let queue = sessions.get(id).map(|s| s.queue.clone()).unwrap_or_default();
        sessions.insert(
            id.to_string(),
            Sess {
                stored: Stored {
                    session_id: id.to_string(),
                    agent: req.agent.clone(),
                    cwd: req.cwd.clone(),
                    label: req.label.clone(),
                    mcp: req.mcp.clone(),
                    loadable,
                    turn_running: false,
                    ended: None,
                },
                agent: None,
                state: State::Idle,
                changed_at: Timestamp::now(),
                permission: None,
                queue,
                turn: false,
                turn_from: None,
                send_after_cancel: false,
                recorder,
                replaying,
                seen: VecDeque::new(),
            },
        );
    }

    /// What the agent sends, until it exits.
    async fn follow(self: Arc<Self>, id: String, pid: u32, mut rx: mpsc::UnboundedReceiver<Event>) {
        while let Some(ev) = rx.recv().await {
            match ev {
                Event::Update { session, update } => {
                    let mut sessions = self.sessions.lock().expect("sessions");
                    if let Some(s) = sessions.get_mut(&session).filter(|s| !s.replaying) {
                        s.recorder.update(&update);
                    }
                }
                Event::Permission { session, request, reply } => {
                    let p = Permission {
                        id: format!("acp-{}", Timestamp::now().as_nanosecond()),
                        at: Timestamp::now(),
                        tool_call: request.get("toolCall").cloned().unwrap_or(Value::Null),
                        options: request["options"].as_array().cloned().unwrap_or_default(),
                    };
                    let mut sessions = self.sessions.lock().expect("sessions");
                    let Some(s) = sessions.get_mut(&session) else {
                        let _ = reply.send(json!({"outcome": {"outcome": "cancelled"}}));
                        continue;
                    };
                    s.recorder.flush();
                    s.permission = Some((p, reply));
                    s.set(State::Blocked);
                    drop(sessions);
                    self.changed();
                }
                Event::TurnEnded { session, result } => self.turn_ended(&session, result),
                Event::Exited(why) => {
                    tracing::info!(session = %id, pid, "{why}");
                    // A session resumed since has a newer agent: this one's end isn't the session's.
                    let newer = self
                        .sessions
                        .lock()
                        .expect("sessions")
                        .get(&id)
                        .and_then(|s| s.agent.as_ref())
                        .is_some_and(|a| a.pid != pid);
                    if !newer {
                        self.end(&id, &why);
                    }
                    return;
                }
            }
        }
    }

    /// The session's agent is gone: what waited on it is dropped (its prompt), what was queued stays for a resume.
    fn end(&self, id: &str, why: &str) {
        if self.stopping.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        {
            let mut sessions = self.sessions.lock().expect("sessions");
            let Some(s) = sessions.get_mut(id) else { return };
            if s.stored.ended.is_some() {
                return;
            }
            if s.turn {
                s.recorder.notice(&format!("The turn ended because {why}."));
            }
            s.recorder.flush();
            s.agent = None;
            s.permission = None;
            s.turn = false;
            s.turn_from = None;
            s.stored.ended = Some(Ended { at: Timestamp::now(), why: why.to_string() });
            s.set(State::Ended);
        }
        self.save();
        self.changed();
    }

    fn prompt(self: &Arc<Self>, p: wire::Prompt) -> Result<&'static str, RpcError> {
        let mut sessions = self.sessions.lock().expect("sessions");
        let s = sessions.get_mut(&p.session_id).filter(|s| s.agent.is_some()).ok_or_else(|| gone(&p.session_id))?;
        if let Some(mid) = &p.message_id {
            if s.seen.contains(mid) {
                return Ok("said");
            }
            s.seen.push_back(mid.clone());
            if s.seen.len() > SEEN_IDS {
                s.seen.pop_front();
            }
        }
        s.queue.push_back(Queued { text: p.text, at: Timestamp::now(), from: p.from, message_id: p.message_id });
        if s.turn || s.permission.is_some() {
            drop(sessions);
            self.changed();
            return Ok("queued");
        }
        drop(sessions);
        self.next_turn(&p.session_id);
        Ok("said")
    }

    /// Send everything queued as the next turn, when no turn runs.
    fn next_turn(self: &Arc<Self>, id: &str) {
        let (peer, events, text) = {
            let mut sessions = self.sessions.lock().expect("sessions");
            let Some(s) = sessions.get_mut(id) else { return };
            let Some((peer, events)) = s.agent.as_ref().map(|a| (a.peer.clone(), a.events.clone())) else { return };
            if s.turn || s.queue.is_empty() {
                return;
            }
            let queued: Vec<Queued> = s.queue.drain(..).collect();
            for q in &queued {
                s.recorder.prompt(&q.text);
            }
            s.turn = true;
            s.turn_from = queued.last().and_then(|q| q.from.clone());
            s.set(State::Working);
            let text = queued.iter().map(|q| q.text.as_str()).collect::<Vec<_>>().join("\n\n");
            (peer, events, text)
        };
        self.save();
        self.changed();
        let (host, id) = (self.clone(), id.to_string());
        tokio::spawn(async move {
            let req = json!({"sessionId": id, "prompt": [{"type": "text", "text": text}]});
            let result: Result<Value, RpcError> = peer.request("session/prompt", &req).await;
            if let Err(gone) = events.send(Event::TurnEnded { session: id.clone(), result }) {
                // The agent's events aren't followed any more (it ended): nothing is written out of order now.
                if let Event::TurnEnded { result, .. } = gone.0 {
                    host.turn_ended(&id, result);
                }
            }
        });
    }

    fn turn_ended(self: &Arc<Self>, id: &str, r: Result<Value, RpcError>) {
        let send_queued = {
            let mut sessions = self.sessions.lock().expect("sessions");
            let Some(s) = sessions.get_mut(id) else { return };
            if s.agent.is_none() {
                return;
            }
            s.recorder.flush();
            match &r {
                Ok(v) if v["stopReason"].as_str() == Some("cancelled") => s.recorder.notice("The turn was stopped."),
                Ok(v) if v["stopReason"].as_str() == Some("refusal") => s.recorder.notice("The agent refused."),
                Ok(v) if matches!(v["stopReason"].as_str(), Some("max_tokens" | "max_turn_requests")) => {
                    s.recorder.notice("The turn hit the agent's limit and stopped.")
                }
                Ok(_) => {}
                Err(e) if e.code == code::CLOSED => {}
                Err(e) => s.recorder.notice(&format!("The turn failed: {}", e.message)),
            }
            s.turn = false;
            s.turn_from = None;
            s.send_after_cancel = false;
            if let Some((_, reply)) = s.permission.take() {
                let _ = reply.send(json!({"outcome": {"outcome": "cancelled"}}));
            }
            s.set(State::Idle);
            !s.queue.is_empty()
        };
        self.save();
        self.changed();
        if send_queued {
            self.next_turn(id);
        }
    }

    fn cancel(&self, id: &str, then_send: bool) -> Result<bool, RpcError> {
        let mut sessions = self.sessions.lock().expect("sessions");
        let s = sessions.get_mut(id).filter(|s| s.agent.is_some()).ok_or_else(|| gone(id))?;
        if !s.turn {
            return Ok(false);
        }
        s.send_after_cancel |= then_send;
        // ACP: a client that cancels answers the turn's open permission requests `cancelled` itself.
        if let Some((_, reply)) = s.permission.take() {
            let _ = reply.send(json!({"outcome": {"outcome": "cancelled"}}));
            s.set(State::Working);
        }
        if let Some(a) = &s.agent {
            a.cancel(id);
        }
        Ok(true)
    }

    fn answer(&self, a: wire::Answer) -> Result<(), RpcError> {
        let mut sessions = self.sessions.lock().expect("sessions");
        let s = sessions.get_mut(&a.session_id).filter(|s| s.agent.is_some()).ok_or_else(|| gone(&a.session_id))?;
        let showing = s.permission.as_ref().is_some_and(|(p, _)| p.id == a.prompt);
        if !showing {
            return Err(RpcError::new(code::PROMPT_GONE, "that prompt isn't showing any more"));
        }
        let offered =
            s.permission.as_ref().is_some_and(|(p, _)| p.options.iter().any(|o| o["optionId"] == json!(a.option_id)));
        if !offered {
            return Err(RpcError::invalid_params(format!("the prompt has no option {}", a.option_id)));
        }
        let (_, reply) = s.permission.take().expect("checked above");
        let _ = reply.send(json!({"outcome": {"outcome": "selected", "optionId": a.option_id}}));
        s.set(if s.turn { State::Working } else { State::Idle });
        drop(sessions);
        self.changed();
        Ok(())
    }

    /// Take a queued message back out: its text, or none when it isn't queued (it was sent meanwhile).
    fn withdraw(&self, id: &str, message_id: &str) -> Result<Option<String>, RpcError> {
        let mut sessions = self.sessions.lock().expect("sessions");
        let s = sessions.get_mut(id).ok_or_else(|| gone(id))?;
        let at = s.queue.iter().position(|q| q.message_id.as_deref() == Some(message_id));
        let text = at.and_then(|i| s.queue.remove(i)).map(|q| q.text);
        drop(sessions);
        self.changed();
        Ok(text)
    }

    fn close(&self, id: &str) -> Result<(), RpcError> {
        let pid = {
            let sessions = self.sessions.lock().expect("sessions");
            let s = sessions.get(id).filter(|s| s.agent.is_some()).ok_or_else(|| gone(id))?;
            s.agent.as_ref().map(|a| a.pid)
        };
        self.end(id, "it was closed");
        if let Some(pid) = pid.filter(|p| *p > 0) {
            let _ = nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid as i32), nix::sys::signal::Signal::SIGTERM);
        }
        Ok(())
    }

    /// Before the host exits: its record says which sessions were live (and which ran a turn), and their agents are
    /// stopped, not left behind without anyone reading them.
    fn stop_agents(&self) {
        self.stopping.store(true, std::sync::atomic::Ordering::SeqCst);
        self.save();
        for s in self.sessions.lock().expect("sessions").values() {
            if let Some(pid) = s.agent.as_ref().map(|a| a.pid).filter(|p| *p > 0) {
                let _ =
                    nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid as i32), nix::sys::signal::Signal::SIGTERM);
            }
        }
    }

    /// No turn runs, no prompt waits, and every live session could be loaded again: the host may restart.
    fn may_restart(&self) -> bool {
        self.sessions
            .lock()
            .expect("sessions")
            .values()
            .filter(|s| s.agent.is_some())
            .all(|s| !s.turn && s.permission.is_none() && s.stored.loadable)
    }
}

struct FromPlugin(Arc<Host>);

#[async_trait]
impl Handler for FromPlugin {
    async fn request(&self, peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
        let host = &self.0;
        let id = || p["sessionId"].as_str().map(str::to_string).ok_or_else(|| RpcError::invalid_params("sessionId"));
        match method {
            method::HELLO => {
                let mut plugins = host.plugins.lock().expect("plugins");
                plugins.retain(|x| !x.is_closed());
                plugins.push(peer.clone());
                drop(plugins);
                answer(&host.info())
            }
            method::START => {
                let r: wire::Start = params(p)?;
                let id = host.start(r, None).await.map_err(RpcError::refused)?;
                Ok(json!({"sessionId": id}))
            }
            method::LIST => {
                let sessions: Vec<SessionView> =
                    host.sessions.lock().expect("sessions").values().map(Sess::view).collect();
                Ok(json!({"sessions": sessions}))
            }
            method::PROMPT => {
                let r: wire::Prompt = params(p)?;
                Ok(json!({"done": host.prompt(r)?}))
            }
            method::CANCEL => {
                if !host.cancel(&id()?, false)? {
                    return Err(RpcError::new(code::BUSY, "no turn is running, so there's nothing to stop"));
                }
                Ok(json!({}))
            }
            method::SEND_NOW => {
                let id = id()?;
                if !host.cancel(&id, true)? {
                    host.next_turn(&id);
                }
                Ok(json!({}))
            }
            method::ANSWER => {
                host.answer(params(p)?)?;
                Ok(json!({}))
            }
            method::WITHDRAW => {
                let mid = p["messageId"].as_str().ok_or_else(|| RpcError::invalid_params("messageId"))?;
                Ok(match host.withdraw(&id()?, mid)? {
                    Some(text) => json!({"done": "withdrawn", "text": text}),
                    None => json!({"done": "nothing"}),
                })
            }
            method::CLOSE => {
                host.close(&id()?)?;
                Ok(json!({}))
            }
            _ => Err(RpcError::method_not_found(method)),
        }
    }
}

/// The binary the service starts (its stable path, which a release repoints) and what it names now.
fn binary_identity(launched_as: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(launched_as).ok()?;
    Some((m.dev(), m.ino()))
}

pub fn make_private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

/// Run the host until it's stopped, or until it moves to a new binary (it exits, and its service manager starts the
/// new one).
pub async fn serve(home: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = wire::host_dir(home);
    make_private_dir(&dir)?;
    let socket = wire::socket_path(home);
    if tokio::net::UnixStream::connect(&socket).await.is_ok() {
        anyhow::bail!("another fleetlayer-acp host already answers on {}", socket.display());
    }
    let _ = std::fs::remove_file(&socket);
    let listener = tokio::net::UnixListener::bind(&socket)?;
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
    let host = Arc::new(Host {
        dir: dir.clone(),
        started_at: Timestamp::now(),
        sessions: Mutex::default(),
        plugins: Mutex::default(),
        last_start: Mutex::default(),
        upgrade_waiting_since: Mutex::default(),
        stopping: Default::default(),
    });
    tracing::info!(socket = %socket.display(), version = env!("CARGO_PKG_VERSION"), "fleetlayer-acp host listening");
    tokio::spawn(restore(host.clone()));
    let launched_as = std::env::args_os().next().map(PathBuf::from).filter(|p| p.is_absolute());
    let identity = launched_as.as_deref().and_then(binary_identity);
    let mut tick = tokio::time::interval(Duration::from_secs(30));
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    loop {
        tokio::select! {
            conn = listener.accept() => {
                let Ok((stream, _)) = conn else { continue };
                let (r, w) = stream.into_split();
                let _ = fleetlayer_plugin::connect(r, w, Arc::new(FromPlugin(host.clone())));
            }
            _ = tick.tick() => {
                let replaced = match (&launched_as, identity) {
                    (Some(p), Some(id)) => binary_identity(p).is_some_and(|now| now != id),
                    _ => false,
                };
                if !replaced {
                    continue;
                }
                host.upgrade_waiting_since.lock().expect("upgrade").get_or_insert_with(Timestamp::now);
                if host.may_restart() {
                    tracing::info!("the binary was replaced and nothing is running: restarting onto it");
                    host.stop_agents();
                    return Ok(());
                }
            }
            _ = term.recv() => {
                tracing::info!("stopping: the live sessions are loaded again when the host next starts");
                host.stop_agents();
                return Ok(());
            }
        }
    }
}

/// Load again, after a restart, each session that was live when the host stopped; end the others.
async fn restore(host: Arc<Host>) {
    let path = host.dir.join("sessions.json");
    let stored: Vec<Stored> =
        std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let transcripts = host.dir.join("transcripts");
    let mut reload = vec![];
    {
        let mut sessions = host.sessions.lock().expect("sessions");
        let mut ids = HashSet::new();
        for st in stored {
            if !ids.insert(st.session_id.clone()) {
                continue;
            }
            let mut recorder = Recorder::new(&transcripts, &st.session_id);
            let mut st = st;
            let was_live = st.ended.is_none();
            if was_live && st.turn_running {
                recorder.notice("A turn was cut short when Fleetlayer's agent host stopped.");
            }
            if was_live && st.loadable {
                reload.push(st.clone());
            } else if was_live {
                st.ended = Some(Ended {
                    at: Timestamp::now(),
                    why: "the agent host restarted, and this agent can't load a session again".into(),
                });
            }
            let state = if st.ended.is_some() { State::Ended } else { State::Idle };
            sessions.insert(
                st.session_id.clone(),
                Sess {
                    stored: Stored { turn_running: false, ..st },
                    agent: None,
                    state,
                    changed_at: Timestamp::now(),
                    permission: None,
                    queue: VecDeque::new(),
                    turn: false,
                    turn_from: None,
                    send_after_cancel: false,
                    recorder,
                    replaying: false,
                    seen: VecDeque::new(),
                },
            );
        }
    }
    host.save();
    for st in reload {
        let req = wire::Start {
            agent: st.agent.clone(),
            cwd: st.cwd.clone(),
            label: st.label.clone(),
            mcp: st.mcp.clone(),
            resume: Some(st.session_id.clone()),
        };
        // Marked ended until loaded, so nothing is sent to an agent that isn't there yet.
        if let Some(s) = host.sessions.lock().expect("sessions").get_mut(&st.session_id) {
            s.stored.ended = Some(Ended { at: Timestamp::now(), why: "loading it again after a restart".into() });
            s.state = State::Ended;
        }
        if let Err(e) = host.start(req, Some("Fleetlayer's agent host restarted, and loaded the session again.")).await
        {
            tracing::warn!(session = %st.session_id, "loading again after a restart: {e}");
            if let Some(s) = host.sessions.lock().expect("sessions").get_mut(&st.session_id) {
                s.stored.ended = Some(Ended { at: Timestamp::now(), why: format!("it couldn't be loaded again: {e}") });
            }
            host.save();
            host.changed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Quiet;

    #[async_trait]
    impl Handler for Quiet {
        async fn request(&self, _: &Peer, m: &str, _: Value) -> Result<Value, RpcError> {
            Err(RpcError::method_not_found(m))
        }
    }

    fn fake(env: &[(&str, &str)]) -> AgentSpec {
        AgentSpec {
            name: "fake-acp".into(),
            program: "python3".into(),
            args: vec![format!("{}/e2e/fake-agent.py", env!("CARGO_MANIFEST_DIR"))],
            env: env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            mode: Some("plan".into()),
        }
    }

    async fn connect(home: &Path) -> Peer {
        let socket = wire::socket_path(home);
        for _ in 0..100 {
            if let Ok(s) = tokio::net::UnixStream::connect(&socket).await {
                let (r, w) = s.into_split();
                let (peer, _) = fleetlayer_plugin::connect(r, w, Arc::new(Quiet));
                let _: HostInfo = peer.request(method::HELLO, &json!({})).await.unwrap();
                return peer;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the host didn't listen");
    }

    async fn view(peer: &Peer, id: &str) -> SessionView {
        let v: Value = peer.request(method::LIST, &json!({})).await.unwrap();
        let all: Vec<SessionView> = serde_json::from_value(v["sessions"].clone()).unwrap();
        all.into_iter().find(|s| s.session_id == id).expect("listed")
    }

    /// Wait (up to 10 s) until the session's view passes `ok`.
    async fn until(peer: &Peer, id: &str, what: &str, ok: impl Fn(&SessionView, &str) -> bool) -> SessionView {
        for _ in 0..200 {
            let v = view(peer, id).await;
            let t = std::fs::read_to_string(&v.transcript).unwrap_or_default();
            if ok(&v, &t) {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let v = view(peer, id).await;
        panic!("{what}: {v:?}\n{}", std::fs::read_to_string(&v.transcript).unwrap_or_default());
    }

    async fn prompt(peer: &Peer, id: &str, text: &str, mid: Option<&str>) -> String {
        let r: Value = peer
            .request(method::PROMPT, &json!({"sessionId": id, "text": text, "messageId": mid, "from": "person:sam"}))
            .await
            .unwrap();
        r["done"].as_str().unwrap().to_string()
    }

    #[tokio::test]
    async fn a_session_runs_turns_queues_asks_stops_and_comes_back_after_a_restart() {
        let home = tempfile::tempdir().unwrap();
        let h = home.path().to_path_buf();
        let task = tokio::spawn(async move { serve(&h).await });
        let peer = connect(home.path()).await;
        // A version it doesn't speak is refused, with both versions named.
        let bad = wire::Start {
            agent: fake(&[("FAKE_ACP_VERSION", "2")]),
            cwd: home.path().to_string_lossy().into(),
            label: "bad".into(),
            mcp: None,
            resume: None,
        };
        let e = peer.request::<_, Value>(method::START, &bad).await.unwrap_err();
        assert!(e.message.contains("version 2") && e.message.contains("version 1"), "{e:?}");
        let info: HostInfo = peer.request(method::HELLO, &json!({})).await.unwrap();
        assert!(info.last_start.unwrap().error.is_some(), "the failed start is in hello");

        let start = wire::Start { agent: fake(&[]), label: "api".into(), ..bad };
        let v: Value = peer.request(method::START, &start).await.unwrap();
        let id = v["sessionId"].as_str().unwrap().to_string();
        assert_eq!(prompt(&peer, &id, "hello", Some("m0")).await, "said");
        assert_eq!(prompt(&peer, &id, "hello", Some("m0")).await, "said", "a retry is taken once");
        until(&peer, &id, "the first turn", |v, t| v.state == State::Idle && t.contains("pong: hello")).await;

        // A turn that runs: what's said meanwhile is queued, can be taken back, and goes next after a stop.
        assert_eq!(prompt(&peer, &id, "SLOW", None).await, "said");
        assert_eq!(prompt(&peer, &id, "next one", Some("m1")).await, "queued");
        assert_eq!(prompt(&peer, &id, "take me back", Some("m2")).await, "queued");
        let w: Value = peer.request(method::WITHDRAW, &json!({"sessionId": id, "messageId": "m2"})).await.unwrap();
        assert_eq!((w["done"].as_str(), w["text"].as_str()), (Some("withdrawn"), Some("take me back")));
        assert_eq!(view(&peer, &id).await.queue.len(), 1);
        let _: Value = peer.request(method::CANCEL, &json!({"sessionId": id})).await.unwrap();
        let v = until(&peer, &id, "the queued message after the stop", |v, t| {
            v.state == State::Idle && t.contains("The turn was stopped.") && t.contains("pong: next one")
        })
        .await;
        assert!(v.queue.is_empty());
        let e = peer.request::<_, Value>(method::CANCEL, &json!({"sessionId": id})).await.unwrap_err();
        assert_eq!(e.code, code::BUSY, "nothing to stop");

        // A permission prompt: only one of its own options answers it.
        assert_eq!(prompt(&peer, &id, "ASK first", None).await, "said");
        let v = until(&peer, &id, "the prompt", |v, _| v.state == State::Blocked).await;
        let p = v.permission.unwrap();
        assert_eq!(p.tool_call["rawInput"]["command"], "touch /tmp/x");
        let wrong = json!({"sessionId": id, "prompt": p.id, "optionId": "maybe"});
        assert!(peer.request::<_, Value>(method::ANSWER, &wrong).await.is_err());
        let stale = json!({"sessionId": id, "prompt": "acp-0", "optionId": "yes"});
        assert_eq!(peer.request::<_, Value>(method::ANSWER, &stale).await.unwrap_err().code, code::PROMPT_GONE);
        let _: Value =
            peer.request(method::ANSWER, &json!({"sessionId": id, "prompt": p.id, "optionId": "yes"})).await.unwrap();
        until(&peer, &id, "the answer", |v, t| v.state == State::Idle && t.contains("picked yes")).await;

        // The host stops (a new binary, a reboot): started again, it loads the session back, idle.
        let _ = peer.request::<_, Value>(method::LIST, &json!({})).await;
        task.abort();
        let _ = task.await;
        let h = home.path().to_path_buf();
        let task = tokio::spawn(async move { serve(&h).await });
        let peer = connect(home.path()).await;
        until(&peer, &id, "loaded again", |v, t| {
            v.state == State::Idle && t.contains("loaded the session again") && !t.contains("history replayed")
        })
        .await;
        assert_eq!(prompt(&peer, &id, "after", None).await, "said");
        until(&peer, &id, "a turn after the restart", |v, t| v.state == State::Idle && t.contains("pong: after")).await;

        // Closed: it ends, and stays listed for a resume.
        let _: Value = peer.request(method::CLOSE, &json!({"sessionId": id})).await.unwrap();
        let v = until(&peer, &id, "closed", |v, _| v.state == State::Ended).await;
        assert!(v.loadable && v.ended.unwrap().why.contains("closed"));
        assert_eq!(
            peer.request::<_, Value>(method::PROMPT, &json!({"sessionId": id, "text": "x"})).await.unwrap_err().code,
            code::NOT_HERE
        );
        task.abort();
    }
}
