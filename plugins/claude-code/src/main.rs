//! fleetlayer-claude-code: the harness plugin for Claude Code (`docs/protocol.md` section 5). It lists the Claude
//! Code sessions on this machine that can take a message through Claude Code's own messaging socket, delivers through
//! it (so the agent sees who a message is from, and nothing is typed into the person's terminal), and points the node
//! at each session's transcript.
//!
//! Before a session starts for an agent, it marks the session's folder trusted (`trust.rs`), and it finds where a
//! stored session worked so it can be resumed by its ID alone.
//!
//! Config (all optional): `claude_dir`, Claude Code's directory (default `~/.claude`); `claude_json`, its settings
//! file (default `~/.claude.json`, or `.claude.json` inside a configured `claude_dir`).
//!
//! A machine whose sessions run in bypass-permissions mode needs `"crossSessionInbound": "accept"` in
//! `~/.claude/settings.json`, or Claude Code holds every message for the person's approval in the tab.

mod ask_hook;
mod basics;
mod hooks;
mod managed;
mod model;
mod queue;
mod socket;
mod trust;
mod version;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use fleetlayer_plugin::{Handler, Peer, answer, params};
use fleetlayer_protocol::acp::{
    self, Capabilities, Implementation, InitializeRequest, InitializeResponse, ListSessionsResponse, SessionInfo,
    SessionInfoTag, SessionInfoUpdate, SessionNotification, SessionUpdate,
};
use fleetlayer_protocol::ext::{
    self, AnswerCapabilities, Deliver, Delivered, HarnessRole, NodeMeta, PictureLimits, PluginMeta, PromptCapabilities,
    PromptKind, QueueCapabilities, Roles, SayCapabilities, SessionCapabilities, SessionMeta, SessionModel,
    SlashCommand, Via, WhileWorking, meta_key,
};
use fleetlayer_protocol::rpc::{RpcError, code};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;

#[derive(Debug, Default, Deserialize)]
struct Config {
    claude_dir: Option<PathBuf>,
    claude_json: Option<PathBuf>,
    /// Install the hooks that report blocked prompts and background work (default true); false takes them out.
    hooks: Option<bool>,
    /// Put Fleetlayer's basics in every session's context through a `SessionStart` hook (default true); false takes
    /// the hook out (`basics.rs`).
    basics: Option<bool>,
    /// Turn `AskUserQuestion` into `fleetlayer ask` where the node's questions plugin serves the session (default false;
    /// `ask_hook.rs`): a question that doesn't stop the session.
    ask: Option<bool>,
}

#[derive(Default)]
struct Plugin {
    claude_dir: Mutex<Option<PathBuf>>,
    claude_json: Mutex<Option<PathBuf>>,
    watching: Mutex<bool>,
    /// What each session is blocked on, from the hooks.
    tracker: std::sync::Mutex<hooks::Tracker>,
    hooks_started: Mutex<bool>,
    /// Each running session's queued messages, from its transcript, as last read (`follow_queues` reads them).
    queued: std::sync::Mutex<std::collections::HashMap<String, Vec<ext::QueuedMessage>>>,
    /// Each running session's queue for the node alone (`_fleetlayer.dev/harness/queue`), as the last read left it.
    queues: std::sync::Mutex<std::collections::HashMap<String, ext::QueueReport>>,
    /// The sessions whose last turn was looked up in their transcript (once each, since this plugin started).
    seeded: std::sync::Mutex<std::collections::HashSet<String>>,
    /// Each running session's model, from the hooks and its transcript.
    models: std::sync::Mutex<model::Models>,
}

impl Plugin {
    async fn dir(&self) -> Result<PathBuf, RpcError> {
        self.claude_dir.lock().await.clone().ok_or_else(|| RpcError::refused("initialize first"))
    }

    /// The sessions that can take a message now.
    async fn deliverable(&self) -> Result<Vec<socket::Registration>, RpcError> {
        let dir = self.dir().await?.join("sessions");
        let mut regs: Vec<_> = socket::registrations(&dir).await.into_iter().filter(socket::usable).collect();
        regs.sort_by(|a, b| a.session_id.cmp(&b.session_id));
        regs.dedup_by(|a, b| a.session_id == b.session_id);
        Ok(regs)
    }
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
                    .ok_or_else(|| RpcError::refused("fleetlayer-claude-code runs under a Fleetlayer node"))?;
                let config: Config = serde_json::from_value(node.config).unwrap_or_default();
                let claude_json = config.claude_json.clone().unwrap_or_else(|| match &config.claude_dir {
                    Some(d) => d.join(".claude.json"),
                    None => PathBuf::from(&node.home).join(".claude.json"),
                });
                *plugin.claude_json.lock().await = Some(claude_json);
                let want_hooks = config.hooks.unwrap_or(true);
                let want_own = (config.basics.unwrap_or(true), config.ask.unwrap_or(false));
                *plugin.claude_dir.lock().await =
                    Some(config.claude_dir.unwrap_or_else(|| PathBuf::from(&node.home).join(".claude")));
                let settings_file = plugin.dir().await?.join("settings.json");
                start_hooks(
                    plugin.clone(),
                    peer.clone(),
                    PathBuf::from(&node.home),
                    settings_file,
                    want_hooks,
                    want_own,
                )
                .await;
                let meta = PluginMeta::new(Roles {
                    harness: Some(HarnessRole {
                        harnesses: vec!["claude".into()],
                        deliver: true,
                        transcripts: true,
                        prepare: true,
                        locate: true,
                        list: true,
                        say: false,
                        answer: false,
                        create: false,
                        interrupt: false,
                        send_now: false,
                        hosts: false,
                        withdraw: false,
                        inbox: false,
                        capabilities: Some(capabilities(want_hooks)),
                    }),
                    ..Default::default()
                });
                answer(&InitializeResponse {
                    protocol_version: fleetlayer_protocol::ACP_PROTOCOL,
                    agent_capabilities: Capabilities {
                        meta: Some(ext::meta_with(meta_key::PLUGIN, &meta)),
                        ..Default::default()
                    },
                    agent_info: Some(Implementation {
                        name: "fleetlayer-claude-code".into(),
                        title: Some("Claude Code".into()),
                        version: env!("CARGO_PKG_VERSION").into(),
                    }),
                    auth_methods: vec![],
                })
            }
            ext::method::PING => Ok(json!({})),
            acp::method::SESSION_LIST => {
                let regs = plugin.deliverable().await?;
                let mut watching = plugin.watching.lock().await;
                if !*watching {
                    *watching = true;
                    tokio::spawn(watch(plugin.clone(), peer.clone()));
                    tokio::spawn(follow_queues(plugin.clone(), peer.clone()));
                }
                // A session the hooks haven't spoken of since this plugin started still has a last turn, and maybe
                // a question or plan waiting for its answer: its transcript's. Read once per session per start.
                let dir = plugin.dir().await?;
                for r in &regs {
                    if !plugin.seeded.lock().expect("seeded").insert(r.session_id.clone()) {
                        continue;
                    }
                    let Some(path) = socket::transcript(&dir, &r.session_id) else { continue };
                    let (turn, asked) = (hooks::last_turn(&path), hooks::unanswered(&path, &r.session_id));
                    let mut tracker = plugin.tracker.lock().expect("tracker");
                    if let Some(turn) = turn {
                        tracker.seed_turn(&r.session_id, turn);
                    }
                    if let Some((event, at)) = asked
                        && tracker.get(&r.session_id).is_none_or(|w| w.prompt.is_none())
                    {
                        tracker.event(&event, at);
                    }
                }
                let installed = version::installed();
                let sessions = regs
                    .into_iter()
                    .map(|r| {
                        let restart = version::reason(r.version.as_deref(), installed.as_deref());
                        let waiting = plugin.tracker.lock().expect("tracker").get(&r.session_id).cloned();
                        let meta = SessionMeta {
                            harness: Some("claude".into()),
                            deliverable: Some(true),
                            prompt: waiting.as_ref().and_then(|w| w.prompt.clone()).map(Some),
                            turn: waiting.as_ref().and_then(|w| w.turn.clone()),
                            background: waiting.and_then(|w| w.background),
                            started_at: r.started_at.and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok()),
                            queued: plugin.queued.lock().expect("queued").get(&r.session_id).cloned(),
                            restart_needed: Some(restart.into_iter().collect()),
                            model: plugin.models.lock().expect("models").of(&r.session_id),
                            ..Default::default()
                        };
                        SessionInfo {
                            session_id: r.session_id,
                            cwd: r.cwd,
                            title: r.name,
                            updated_at: None,
                            meta: Some(ext::meta_with(meta_key::SESSION, &meta)),
                        }
                    })
                    .collect();
                answer(&ListSessionsResponse { sessions, next_cursor: None })
            }
            ext::method::SESSION_DELIVER => {
                let d: Deliver = params(p)?;
                let dir = plugin.dir().await?.join("sessions");
                let reg = socket::find(&dir, &d.session_id).await.ok_or_else(|| {
                    RpcError::new(code::NO_CHANNEL, format!("no Claude Code session {} is registered", d.session_id))
                })?;
                // The registered process has ended: the session is gone, and its pane may be a plain shell by now,
                // where typing the message in would run it. Say so, so the node doesn't fall back to typing.
                if !socket::pid_alive(reg.pid) {
                    return Err(RpcError::not_here(format!(
                        "Claude Code session {} has ended (its process is gone)",
                        d.session_id
                    )));
                }
                let (from_name, text) = socket::parts(&d);
                match socket::send(&dir, &reg, &from_name, text).await {
                    Ok(()) => answer(&Delivered { via: Via::HarnessChannel }),
                    Err(socket::SendError::NoChannel(m)) => Err(RpcError::new(code::NO_CHANNEL, m)),
                    Err(socket::SendError::Gone(m)) => Err(RpcError::not_here(m)),
                    Err(socket::SendError::Failed(m)) => Err(RpcError::refused(m)),
                }
            }
            ext::method::HARNESS_TRANSCRIPT => {
                let id =
                    p.get("sessionId").and_then(Value::as_str).ok_or_else(|| RpcError::invalid_params("sessionId"))?;
                let dir = plugin.dir().await?;
                // A subagent's, when `agentId` names one.
                let path = match p.get("agentId").and_then(Value::as_str) {
                    Some(agent) => socket::subagent_transcript(&dir, id, agent).ok_or_else(|| {
                        RpcError::new(code::UNKNOWN_SESSION, format!("no transcript for subagent {agent} of {id}"))
                    })?,
                    None => socket::transcript(&dir, id).ok_or_else(|| {
                        RpcError::new(code::UNKNOWN_SESSION, format!("no transcript for session {id}"))
                    })?,
                };
                answer(&json!({"path": path, "format": "claude-jsonl"}))
            }
            ext::method::HARNESS_SUBAGENTS => {
                let id = p
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| RpcError::invalid_params("sessionId"))?
                    .to_string();
                let dir = plugin.dir().await?;
                // How much of each description the node wants (it redacts, then cuts further).
                let words = p.get("words").and_then(Value::as_u64).map_or(4096, |w| w.min(4096) as usize);
                let list = tokio::task::spawn_blocking(move || socket::subagents(&dir, &id, words))
                    .await
                    .map_err(|e| RpcError::internal(e.to_string()))?;
                answer(&json!({"subagents": list}))
            }
            ext::method::HARNESS_QUEUE => {
                let id =
                    p.get("sessionId").and_then(Value::as_str).ok_or_else(|| RpcError::invalid_params("sessionId"))?;
                let report =
                    plugin.queues.lock().expect("queues").get(id).cloned().ok_or_else(|| {
                        RpcError::new(code::UNKNOWN_SESSION, format!("no queue read for session {id}"))
                    })?;
                answer(&serde_json::to_value(report).map_err(|e| RpcError::internal(e.to_string()))?)
            }
            ext::method::HARNESS_TRANSCRIPTS => {
                let dir = plugin.dir().await?;
                let list = tokio::task::spawn_blocking(move || socket::transcripts(&dir))
                    .await
                    .map_err(|e| RpcError::internal(e.to_string()))?;
                answer(&json!({"transcripts": list}))
            }
            ext::method::HARNESS_PREPARE => {
                let r: ext::HarnessPrepare = params(p)?;
                // An undo leaves Claude Code's trust as it is: it can't tell an answer it wrote from the person's.
                if r.harness != "claude" || (r.undo && !r.check) {
                    return Ok(json!({}));
                }
                let path =
                    plugin.claude_json.lock().await.clone().ok_or_else(|| RpcError::refused("initialize first"))?;
                if r.check {
                    return Ok(json!({"trusted": trust::is_trusted(&path, &r.cwd).map_err(RpcError::refused)?}));
                }
                trust::mark_trusted(&path, &r.cwd).map_err(RpcError::refused)?;
                tracing::info!(cwd = %r.cwd, "marked the folder trusted for Claude Code");
                Ok(json!({}))
            }
            ext::method::HARNESS_LOCATE => {
                let id =
                    p.get("sessionId").and_then(Value::as_str).ok_or_else(|| RpcError::invalid_params("sessionId"))?;
                let unknown = || RpcError::new(code::UNKNOWN_SESSION, format!("no Claude Code session {id} here"));
                let path = socket::transcript(&plugin.dir().await?, id).ok_or_else(unknown)?;
                let cwd = trust::transcript_cwd(&path).ok_or_else(unknown)?;
                answer(&ext::Located { cwd, harness: "claude".into() })
            }
            _ => Err(RpcError::method_not_found(method)),
        }
    }
}

/// The plugin's own hooks as the node starts (`managed::at_start`): the basics hook and, where the config turns it
/// on, the `AskUserQuestion` hook, each with its mark beside the hooks' socket's state.
fn set_own_hooks(home: &Path, settings: &Path, (basics, ask): (bool, bool)) {
    let exe = std::env::current_exe().and_then(std::fs::canonicalize);
    let mut own = vec![(basics::hook(), basics, "claude-basics-hook")];
    match &exe {
        Ok(exe) => own.push((ask_hook::hook(exe, home), ask, "claude-askuserquestion-hook")),
        Err(e) if ask => tracing::warn!("the AskUserQuestion hook: can't find this plugin's own path: {e}"),
        // Taking it out goes by its mark alone, so any path does.
        Err(_) => {
            own.push((ask_hook::hook(Path::new("fleetlayer-claude-code"), home), false, "claude-askuserquestion-hook"))
        }
    }
    for (hook, want, mark) in own {
        match managed::at_start(&hook, settings, want, &home.join(".local/state/fleetlayer").join(mark)) {
            Ok(what) if what.is_empty() => {}
            Ok(what) => tracing::info!("{what} in {}", settings.display()),
            Err(e) => tracing::warn!("the {} hook in {}: {e}", hook.name, settings.display()),
        }
    }
}

/// Install (or take out) the hooks, keep them installed, and follow what they report.
async fn start_hooks(plugin: Arc<Plugin>, peer: Peer, home: PathBuf, settings: PathBuf, want: bool, own: (bool, bool)) {
    {
        let mut started = plugin.hooks_started.lock().await;
        if *started {
            return;
        }
        *started = true;
    }
    // The plugin's own hooks once, as the node starts (one taken out by hand stays out), before the prompt hooks'
    // task starts, so the two never write at once.
    set_own_hooks(&home, &settings, own);
    if !want {
        match hooks::uninstall(&settings) {
            Ok(true) => tracing::info!("took Fleetlayer's hooks out of {}", settings.display()),
            Ok(false) => {}
            Err(e) => tracing::warn!("taking the hooks out of {}: {e}", settings.display()),
        }
        return;
    }
    // The hook runs this very binary, by absolute path.
    let command = match std::env::current_exe().and_then(std::fs::canonicalize) {
        Ok(exe) => hooks::command(&exe, &home),
        Err(e) => {
            tracing::warn!("can't tell where fleetlayer-claude-code is ({e}); not installing the prompt hooks");
            return;
        }
    };
    // Something else may rewrite the settings file (a config manager, a sync): put them back when they go missing.
    tokio::spawn(async move {
        loop {
            match hooks::install(&settings, &command) {
                Ok(true) => tracing::info!("installed the prompt hooks in {}", settings.display()),
                Ok(false) => {}
                Err(e) => tracing::warn!("installing the prompt hooks in {}: {e}", settings.display()),
            }
            tokio::time::sleep(Duration::from_secs(300)).await;
        }
    });
    let path = hooks::socket_path(&home);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // A socket nobody answers on is left over from an earlier run.
    if path.exists() && std::os::unix::net::UnixStream::connect(&path).is_err() {
        let _ = std::fs::remove_file(&path);
    }
    let listener = match tokio::net::UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            tracing::warn!("listening for hooks on {}: {e} (another node on this account has it?)", path.display());
            return;
        }
    };
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    tracing::info!("listening for Claude Code's hooks on {}", path.display());
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (plugin, peer) = (plugin.clone(), peer.clone());
            tokio::spawn(async move {
                use tokio::io::{AsyncBufReadExt, AsyncReadExt};
                let mut line = String::new();
                let mut r = tokio::io::BufReader::new(stream).take(4 << 20);
                if r.read_line(&mut line).await.is_err() {
                    return;
                }
                let Ok(v) = serde_json::from_str::<Value>(&line) else { return };
                // Its model, when the event says (a start, a switch): told at once.
                let models = {
                    let mut m = plugin.models.lock().expect("models");
                    if m.event(&v, jiff::Timestamp::now()) { m.changed() } else { vec![] }
                };
                tell_models(&peer, models);
                let changed = plugin.tracker.lock().expect("tracker").event(&v, jiff::Timestamp::now());
                if let Some(session) = changed {
                    let waiting = plugin.tracker.lock().expect("tracker").get(&session).cloned().unwrap_or_default();
                    let meta = SessionMeta {
                        prompt: Some(waiting.prompt),
                        background: waiting.background,
                        turn: waiting.turn,
                        ..Default::default()
                    };
                    let n = SessionNotification {
                        session_id: session,
                        update: SessionUpdate::Info(SessionInfoUpdate {
                            session_update: SessionInfoTag::SessionInfoUpdate,
                            title: None,
                            updated_at: None,
                            meta: Some(ext::meta_with(meta_key::SESSION, &meta)),
                        }),
                    };
                    peer.notify(acp::method::SESSION_UPDATE, &n);
                }
            });
        }
    });
}

/// Tell the node each of these sessions' model (`meta.model`).
fn tell_models(peer: &Peer, models: Vec<(String, SessionModel)>) {
    for (session, model) in models {
        let meta = SessionMeta { model: Some(model), ..Default::default() };
        let n = SessionNotification {
            session_id: session,
            update: SessionUpdate::Info(SessionInfoUpdate {
                session_update: SessionInfoTag::SessionInfoUpdate,
                title: None,
                updated_at: None,
                meta: Some(ext::meta_with(meta_key::SESSION, &meta)),
            }),
        };
        peer.notify(acp::method::SESSION_UPDATE, &n);
    }
}

/// Say when the set of deliverable sessions changes (a session started, ended or was resumed).
async fn watch(plugin: Arc<Plugin>, peer: Peer) {
    let mut last: Option<BTreeSet<String>> = None;
    while !peer.is_closed() {
        if let Ok(regs) = plugin.deliverable().await {
            let now: BTreeSet<String> = regs.into_iter().map(|r| r.session_id).collect();
            if last.as_ref().is_some_and(|l| *l != now) {
                peer.notify(ext::method::SESSIONS_CHANGED, &json!({}));
            }
            last = Some(now);
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

/// Follow each running session's transcript for its queued messages, every second, and say when they change.
async fn follow_queues(plugin: Arc<Plugin>, peer: Peer) {
    // Only this task reads the transcripts; the list answers from the snapshot it leaves.
    let mut follower = Some(queue::Follower::default());
    while !peer.is_closed() {
        if let (Ok(regs), Ok(dir)) = (plugin.deliverable().await, plugin.dir().await) {
            let running: Vec<_> = regs
                .into_iter()
                .map(|r| (r.session_id, r.started_at.and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())))
                .collect();
            let mut f = follower.take().unwrap_or_default();
            // Each prompt's tool call, watched for its result: how a question dismissed with Esc (which no hook
            // reports) leaves the session's prompt.
            let (watch, agents) = {
                let t = plugin.tracker.lock().expect("tracker");
                (t.watched(), t.agents())
            };
            let now_running = running.clone();
            let (f, (changed, answered)) = tokio::task::spawn_blocking(move || {
                let out = f.poll_watching(&running, |id| socket::transcript(&dir, id), &watch, &agents);
                (f, out)
            })
            .await
            .unwrap_or_default();
            // Each session's model as its transcript has it now, with the hooks' word.
            let models = {
                let mut m = plugin.models.lock().expect("models");
                m.read(&now_running, f.models());
                m.changed()
            };
            tell_models(&peer, models);
            for (session, call) in answered {
                if !plugin.tracker.lock().expect("tracker").answered(&session, &call) {
                    continue;
                }
                tracing::info!(%session, %call, "a prompt's tool call has its result: the prompt is gone");
                let meta = SessionMeta { prompt: Some(None), ..Default::default() };
                let n = SessionNotification {
                    session_id: session,
                    update: SessionUpdate::Info(SessionInfoUpdate {
                        session_update: SessionInfoTag::SessionInfoUpdate,
                        title: None,
                        updated_at: None,
                        meta: Some(ext::meta_with(meta_key::SESSION, &meta)),
                    }),
                };
                peer.notify(acp::method::SESSION_UPDATE, &n);
            }
            *plugin.queued.lock().expect("queued") = f.all();
            *plugin.queues.lock().expect("queues") = f.reports();
            follower = Some(f);
            for (session, queued) in changed {
                let meta = SessionMeta { queued: Some(queued), ..Default::default() };
                let n = SessionNotification {
                    session_id: session,
                    update: SessionUpdate::Info(SessionInfoUpdate {
                        session_update: SessionInfoTag::SessionInfoUpdate,
                        title: None,
                        updated_at: None,
                        meta: Some(ext::meta_with(meta_key::SESSION, &meta)),
                    }),
                };
                peer.notify(acp::method::SESSION_UPDATE, &n);
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_env_filter(tracing_subscriber::EnvFilter::from_env("FLEETLAYER_LOG"))
        .init();
    // Claude Code runs `<this binary> hook` for each event the plugin installed a hook for.
    if std::env::args().nth(1).as_deref() == Some("hook") {
        hooks::run_hook();
        return;
    }
    fleetlayer_plugin::serve_stdio(Arc::new(Shared(Arc::new(Plugin::default())))).await;
}

/// What Claude Code supports, as the node needs to know it: what it takes typed into its terminal, its queue (read
/// from the transcript), its prompts (only with the hooks installed) and its subagents.
fn capabilities(hooks: bool) -> SessionCapabilities {
    SessionCapabilities {
        say: Some(SayCapabilities {
            while_working: WhileWorking::Queue,
            multiline: true,
            pictures: Some(PictureLimits::say()),
            // The node adds files itself, to any agent that takes several lines.
            files: None,
        }),
        queue: Some(QueueCapabilities { edit: true, send_now: true }),
        interrupt: true,
        prompts: hooks.then(|| PromptCapabilities {
            kinds: vec![PromptKind::Question, PromptKind::Permission, PromptKind::Plan],
            answer: Some(AnswerCapabilities {
                multi_select: true,
                multi_question: true,
                other: true,
                multi_select_other: true,
                only: vec![],
            }),
        }),
        commands: true,
        // The ones that act at once with no arguments and open nothing in the terminal (2.1.337). Not `/model`,
        // `/fast`, `/usage` and the like (each opens a menu or a dialog), nor one that starts a turn (`/init`).
        command_list: vec![
            SlashCommand {
                command: "/compact".into(),
                description: Some("Summarise the conversation so far to free up context".into()),
            },
            SlashCommand {
                command: "/clear".into(),
                description: Some("Start a new conversation in this session".into()),
            },
        ],
        model: Some(model::offered()),
        subagents: true,
        transcript: true,
        missing_plugin: None,
        mcp: true,
        // The session manager's to say (its tab), not the agent's.
        rename: false,
    }
}
