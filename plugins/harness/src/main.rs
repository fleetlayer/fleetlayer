//! fleetlayer-harness: Fleetlayer's harness plugins for pi, OpenCode, Gemini CLI and Cursor's CLI (`docs/protocol.md`
//! section 5, `docs/harnesses.md`). One binary, one plugin process per harness: `fleetlayer-harness <harness>`.
//!
//! - **pi** and **OpenCode** get a small shim inside the agent (`shims/`: pi's extension, OpenCode's plugin), so a
//!   message reaches a running session through the agent's own API and the person sees it in their tab, and what a
//!   session waits on is reported as it happens (`shim.rs`).
//! - **Gemini CLI** and **Cursor's CLI** report through their own hooks (`hooks.rs`). Neither takes a message from
//!   outside, so the node types messages into their terminals.
//!
//! For all four it lists the sessions it knows (with the pane each runs in, so the session manager's unnamed entry
//! gets the agent's own ID), writes their transcripts in one shape (`transcript.rs`), finds where a stored session
//! worked so it can be resumed by its ID, and gets a folder ready before a session starts there.
//!
//! Config (all optional): `dir`, the harness's own folder (pi: `~/.pi/agent` or `$PI_CODING_AGENT_DIR`; OpenCode:
//! `~/.config/opencode`; Gemini CLI: `~/.gemini`; Cursor: `~/.cursor`); `install: false` takes the shim or hooks out
//! again; `program`, the `opencode` command for transcripts (default `opencode`), or the `agy` command for usage
//! (default `~/.local/bin/agy` where agy installed itself, else `agy`).

mod agy;
mod codex;
mod codex_local;
mod codex_tabs;
mod elicit;
mod files;
mod hooks;
mod shim;
mod transcript;
mod usage;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use fleetlayer_plugin::{Handler, Peer, answer, params};
use fleetlayer_protocol::acp::{
    self, Capabilities, Implementation, InitializeRequest, InitializeResponse, ListSessionsResponse, SessionInfo,
    SessionInfoTag, SessionInfoUpdate, SessionNotification, SessionUpdate,
};
use fleetlayer_protocol::ext::{
    self, BlockedPrompt, Deliver, Delivered, HarnessRole, NodeMeta, PluginMeta, PluginStatusReport, PromptKind,
    PromptOption, PromptQuestion, PromptTool, Roles, SessionMeta, TranscriptFile, Via, meta_key,
};
use fleetlayer_protocol::rpc::{RpcError, code};
use serde::Deserialize;
use serde_json::{Value, json};

const PI_SHIM: &str = include_str!("../shims/pi.ts");
const OPENCODE_SHIM: &str = include_str!("../shims/opencode.js");

/// The most transcripts listed for a search, newest first.
const TRANSCRIPTS_MAX: usize = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Pi,
    Codex,
    Opencode,
    Gemini,
    Cursor,
    Agy,
}

impl Kind {
    fn parse(s: &str) -> Option<Kind> {
        match s {
            "pi" => Some(Kind::Pi),
            "codex" => Some(Kind::Codex),
            "opencode" => Some(Kind::Opencode),
            "gemini" => Some(Kind::Gemini),
            "cursor" => Some(Kind::Cursor),
            "agy" => Some(Kind::Agy),
            _ => None,
        }
    }

    /// The harness's name in Fleetlayer and herdr.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Pi => "pi",
            Kind::Codex => "codex",
            Kind::Opencode => "opencode",
            Kind::Gemini => "gemini",
            Kind::Cursor => "cursor",
            Kind::Agy => "agy",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Kind::Pi => "pi",
            Kind::Codex => "Codex",
            Kind::Opencode => "OpenCode",
            Kind::Gemini => "Gemini CLI",
            Kind::Cursor => "Cursor",
            Kind::Agy => "Antigravity CLI",
        }
    }

    /// What the agent supports, as the node needs to know it. pi takes a person's words (and pictures) through its
    /// shim, steered into a running turn, and its shim answers its extensions' dialogs (a select or an input: a
    /// question; a confirm: a permission). The others take no say yet (the node reads only Claude Code's input box,
    /// so what's typed for a person can't be checked before Enter); their prompts are reported (OpenCode's
    /// permissions and questions, Gemini CLI's permission hook) and answered in the terminal.
    fn capabilities(self) -> ext::SessionCapabilities {
        // pi through its shim, Codex through its app-server daemon: a person's words go in and prompts are answered
        // through the agent's own API.
        let api = matches!(self, Kind::Pi | Kind::Codex);
        let kinds = match self {
            Kind::Pi | Kind::Opencode | Kind::Codex => vec![PromptKind::Question, PromptKind::Permission],
            Kind::Gemini => vec![PromptKind::Permission],
            Kind::Cursor | Kind::Agy => vec![],
        };
        ext::SessionCapabilities {
            say: api.then(|| ext::SayCapabilities {
                while_working: ext::WhileWorking::Steer,
                multiline: true,
                pictures: Some(ext::PictureLimits::say()),
                files: None,
            }),
            // Codex's daemon queue: reported, and sent now by steering it in. Never edited: a say steers, so none of
            // the person's messages from Fleetlayer waits there to take back.
            // pi's and OpenCode's queues: reported, from the shim, but never edited or sent now (neither's API can).
            queue: match self {
                Kind::Codex => Some(ext::QueueCapabilities { edit: false, send_now: true }),
                Kind::Pi | Kind::Opencode => Some(ext::QueueCapabilities::default()),
                _ => None,
            },
            interrupt: true,
            prompts: (!kinds.is_empty()).then(|| ext::PromptCapabilities {
                kinds,
                answer: match self {
                    Kind::Pi | Kind::Codex => Some(ext::AnswerCapabilities {
                        other: true,
                        // A question form from Codex (requestUserInput) may hold several questions.
                        multi_question: self == Kind::Codex,
                        ..Default::default()
                    }),
                    // OpenCode's permissions, through its plugin API; its questions have no reply its plugins can
                    // call (the TUI runs no server), so they're answered in its terminal.
                    Kind::Opencode => {
                        Some(ext::AnswerCapabilities { only: vec![PromptKind::Permission], ..Default::default() })
                    }
                    _ => None,
                },
            }),
            transcript: true,
            missing_plugin: None,
            // Codex: its spawned agents, from the rollouts (`_fleetlayer.dev/harness/subagents`).
            subagents: self == Kind::Codex,
            ..Default::default()
        }
    }

    /// What one agent process supports when it's less than [`Kind::capabilities`]: a pi whose dialogs the shim
    /// couldn't take over (`unwrappable`) shows their prompts without answering them.
    fn narrowed(self, reg: &shim::Registration) -> Option<ext::SessionCapabilities> {
        // `headless`: pi without a UI (print or JSON mode) shows no dialogs to answer.
        if self != Kind::Pi || matches!(reg.ui.as_deref(), Some("wrapped" | "headless")) {
            return None;
        }
        let mut c = self.capabilities();
        if let Some(p) = c.prompts.as_mut() {
            p.answer = None;
        }
        Some(c)
    }

    /// The format of the transcript files it hands the node: Codex's rollout as it is, the others' converted copy.
    fn transcript_format(self) -> &'static str {
        if self == Kind::Codex { "codex-jsonl" } else { transcript::FORMAT }
    }

    fn uses_shim(self) -> bool {
        matches!(self, Kind::Pi | Kind::Opencode)
    }

    fn default_dir(self, home: &Path) -> PathBuf {
        let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        match self {
            Kind::Pi => env("PI_CODING_AGENT_DIR").unwrap_or_else(|| home.join(".pi/agent")),
            Kind::Codex => env("CODEX_HOME").unwrap_or_else(|| home.join(".codex")),
            Kind::Opencode => env("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config")).join("opencode"),
            Kind::Gemini => home.join(".gemini"),
            Kind::Cursor => env("CURSOR_CONFIG_DIR").unwrap_or_else(|| home.join(".cursor")),
            // Its settings and conversations are in `antigravity-cli/`, its hooks and MCP servers in `config/`.
            Kind::Agy => home.join(".gemini"),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
struct Config {
    dir: Option<PathBuf>,
    install: Option<bool>,
    program: Option<String>,
}

struct Settings {
    home: PathBuf,
    /// The harness's own folder.
    dir: PathBuf,
    /// Fleetlayer's folder for it (`files::state_dir`).
    state: PathBuf,
    program: String,
    install: bool,
}

struct Plugin {
    kind: Kind,
    settings: OnceLock<Settings>,
    /// What each shim session waits on (pi, OpenCode).
    prompts: Mutex<HashMap<String, BlockedPrompt>>,
    /// What each shim session has queued (pi), and the latest prompt typed in its terminal.
    queues: Mutex<HashMap<String, Vec<ext::QueuedMessage>>>,
    turns: Mutex<HashMap<String, ext::Turn>>,
    /// Codex: the person's threads, through its app-server daemon.
    codex: codex::Follower,
    /// The sessions the hooks reported (Gemini CLI, Cursor).
    tracker: Mutex<hooks::Tracker>,
    /// A problem that stops it doing its job (the shim or hooks couldn't be installed, the hook socket couldn't open).
    problem: Mutex<Option<String>>,
    /// Codex: its sign-in changed while threads work, so its daemon restarts once none does.
    codex_restart: Mutex<Option<String>>,
    /// Codex: the sessions that run their agent in-process, outside the daemon (`codex_local`).
    codex_local: Mutex<Vec<codex_local::Local>>,
    /// Codex: the tab each thread a start made or resumed is for, read from the state folder when first needed.
    codex_tabs: Mutex<Option<codex_tabs::Tabs>>,
}

impl Plugin {
    /// The tab a start made or last resumed Codex thread `id` for.
    fn codex_tab(&self, id: &str) -> Option<String> {
        let state = &self.s().ok()?.state;
        let mut tabs = self.codex_tabs.lock().expect("codex_tabs");
        tabs.get_or_insert_with(|| codex_tabs::Tabs::load(state)).tab(id).map(str::to_string)
    }

    /// Thread `id` is for tab `tab` now. A start goes on if it can't be written: the node then joins the thread by its
    /// folder alone, as before.
    fn record_codex_tab(&self, id: &str, tab: Option<&str>) {
        let (Some(tab), Ok(s)) = (tab.filter(|t| !t.is_empty()), self.s()) else { return };
        let mut tabs = self.codex_tabs.lock().expect("codex_tabs");
        if let Err(e) = tabs.get_or_insert_with(|| codex_tabs::Tabs::load(&s.state)).record(&s.state, id, tab) {
            tracing::warn!(thread = %id, "couldn't record the Codex thread's tab: {e}");
        }
    }

    fn s(&self) -> Result<&Settings, RpcError> {
        self.settings.get().ok_or_else(|| RpcError::refused("initialize first"))
    }

    fn sessions(&self) -> Result<Vec<SessionInfo>, RpcError> {
        let s = self.s()?;
        let harness = Some(self.kind.name().to_string());
        let mut out = vec![];
        if self.kind == Kind::Codex {
            for (id, t) in self.codex.listed() {
                let meta = SessionMeta {
                    harness: harness.clone(),
                    deliverable: Some(true),
                    status: Some(t.status),
                    queued: Some(t.messages()),
                    prompt: Some(t.prompt()),
                    turn: t.turn,
                    model: t.model.as_deref().map(codex_model),
                    start_tab: self.codex_tab(&id),
                    ..Default::default()
                };
                out.push(SessionInfo {
                    session_id: id,
                    cwd: t.cwd,
                    title: t.name,
                    updated_at: None,
                    meta: Some(ext::meta_with(meta_key::SESSION, &meta)),
                });
            }
            // A TUI that runs its agent itself: read from its rollout; messages are typed into its pane.
            for l in self.codex_local.lock().expect("codex_local").iter() {
                let meta = SessionMeta {
                    harness: harness.clone(),
                    address: l.address.clone(),
                    deliverable: Some(false),
                    status: Some(l.status),
                    model: l.model.as_deref().map(codex_model),
                    ..Default::default()
                };
                out.push(SessionInfo {
                    session_id: l.id.clone(),
                    cwd: l.cwd.clone(),
                    title: None,
                    updated_at: None,
                    meta: Some(ext::meta_with(meta_key::SESSION, &meta)),
                });
            }
        } else if self.kind.uses_shim() {
            let prompts = self.prompts.lock().expect("prompts");
            let queues = self.queues.lock().expect("queues");
            let turns = self.turns.lock().expect("turns");
            for reg in shim::registrations(&s.state) {
                let narrowed = self.kind.narrowed(&reg);
                for sess in reg.sessions {
                    let meta = SessionMeta {
                        harness: harness.clone(),
                        address: reg.address.clone(),
                        deliverable: Some(true),
                        prompt: prompts.get(&sess.id).cloned().map(Some),
                        queued: queues.get(&sess.id).cloned(),
                        turn: turns.get(&sess.id).cloned(),
                        capabilities: narrowed.clone(),
                        ..Default::default()
                    };
                    out.push(SessionInfo {
                        session_id: sess.id,
                        cwd: sess.cwd,
                        title: sess.title,
                        updated_at: None,
                        meta: Some(ext::meta_with(meta_key::SESSION, &meta)),
                    });
                }
            }
        } else {
            let mut t = self.tracker.lock().expect("tracker");
            t.prune();
            for (id, sess) in &t.sessions {
                let agy = self.kind == Kind::Agy;
                let meta = SessionMeta {
                    harness: harness.clone(),
                    address: sess.address.clone(),
                    // agy: through its Stop hook. The others: typed in.
                    deliverable: Some(agy),
                    queued: agy.then(|| {
                        sess.pending
                            .iter()
                            .map(|p| ext::QueuedMessage {
                                text: p.text.clone(),
                                at: p.at,
                                from: p.from.clone(),
                                message_id: None,
                            })
                            .collect()
                    }),
                    prompt: sess.prompt.clone().map(Some),
                    ..Default::default()
                };
                out.push(SessionInfo {
                    session_id: id.clone(),
                    cwd: sess.cwd.clone(),
                    title: None,
                    updated_at: None,
                    meta: Some(ext::meta_with(meta_key::SESSION, &meta)),
                });
            }
        }
        Ok(out)
    }

    async fn deliver(&self, d: &Deliver) -> Result<Delivered, RpcError> {
        let s = self.s()?;
        if self.kind == Kind::Codex {
            // Into the thread through the daemon, steered into a running turn, or queued while it waits on an answer:
            // the text names who it's from. Only a thread the daemon can't reach is typed into; one that may have it
            // already isn't.
            return match self.codex.deliver(&d.session_id, &d.text, &d.delivery_id).await {
                Ok(_) => Ok(Delivered { via: Via::HarnessChannel }),
                Err(codex::SayError::NoChannel(m)) => Err(RpcError::new(code::NO_CHANNEL, m)),
                Err(codex::SayError::Waiting(m)) => Err(RpcError::new(code::BLOCKED, m)),
                Err(codex::SayError::Refused(m)) => Err(RpcError::refused(m)),
                Err(codex::SayError::Unsure(m)) => Err(RpcError::internal(m)),
            };
        }
        if self.kind == Kind::Agy {
            let mut t = self.tracker.lock().expect("tracker");
            return agy::deliver(&mut t, &s.state.join("sessions.json"), d);
        }
        if !self.kind.uses_shim() {
            return Err(RpcError::new(
                code::NO_CHANNEL,
                format!("{} takes no message from outside a running session", self.kind.title()),
            ));
        }
        let regs = shim::registrations(&s.state);
        let reg =
            shim::find(&regs, &d.session_id, Some(d.address.as_str()).filter(|a| !a.is_empty())).ok_or_else(|| {
                RpcError::new(
                    code::NO_CHANNEL,
                    format!("no {} process has session {}", self.kind.title(), d.session_id),
                )
            })?;
        match shim::deliver(reg, &d.session_id, &d.text).await {
            Ok(()) => Ok(Delivered { via: Via::HarnessChannel }),
            Err(shim::DeliverError::Gone(m)) => Err(RpcError::not_here(m)),
            Err(shim::DeliverError::NoChannel(m)) => Err(RpcError::new(code::NO_CHANNEL, m)),
            Err(shim::DeliverError::Failed(m)) => Err(RpcError::refused(m)),
            // it may have gone in: the node tells the sender so, and never types it in as well
            Err(shim::DeliverError::Unsure(m)) => Err(RpcError::internal(m)),
        }
    }

    /// The shim process that runs `session` (pi), for a say or an answer through its own API.
    fn shim_for(&self, session: &str, address: Option<&str>) -> Result<shim::Registration, RpcError> {
        let s = self.s()?;
        // pi's takes says and answers; OpenCode's, answers to its permission prompts.
        if !matches!(self.kind, Kind::Pi | Kind::Opencode) {
            return Err(RpcError::method_not_found("only pi's and OpenCode's shims take a say or an answer"));
        }
        let regs = shim::registrations(&s.state);
        shim::find(&regs, session, address.filter(|a| !a.is_empty())).cloned().ok_or_else(|| {
            RpcError::new(code::NO_CHANNEL, format!("no {} process has session {session}", self.kind.title()))
        })
    }

    async fn say(&self, r: &ext::HarnessSay) -> Result<ext::HarnessSaid, RpcError> {
        if self.kind == Kind::Codex {
            let images: Vec<String> = r.images.iter().map(|i| i.path.clone()).collect();
            let done = self.codex.say(&r.session_id, &r.text, &images, r.message_id.as_deref()).await;
            return done.map(|done| ext::HarnessSaid { done }).map_err(|e| RpcError::refused(e.to_string()));
        }
        if self.kind == Kind::Opencode {
            return Err(RpcError::refused("OpenCode takes no message as the person"));
        }
        let reg = self.shim_for(&r.session_id, r.address.as_deref())?;
        let images: Vec<(String, String)> = r.images.iter().map(|i| (i.path.clone(), i.media_type.clone())).collect();
        match shim::say(&reg, &r.session_id, &r.text, &images, r.message_id.as_deref()).await {
            Ok(done) => Ok(ext::HarnessSaid { done }),
            Err(e) => Err(shim_error(e)),
        }
    }

    async fn answer(&self, r: &ext::HarnessAnswer) -> Result<(), RpcError> {
        if self.kind == Kind::Codex {
            return self.codex.answer(&r.session_id, &r.prompt, &r.answers).await.map_err(|e| match e {
                None => RpcError::new(code::PROMPT_GONE, "that prompt isn't showing any more (answered or gone)"),
                Some(m) => RpcError::refused(m),
            });
        }
        let reg = self.shim_for(&r.session_id, r.address.as_deref())?;
        let answers = serde_json::to_value(&r.answers).map_err(|e| RpcError::internal(e.to_string()))?;
        shim::answer(&reg, &r.session_id, &r.prompt, &answers).await.map_err(|e| match e {
            // That prompt was answered in the terminal, or replaced, first.
            shim::DeliverError::Gone(m) => RpcError::new(code::PROMPT_GONE, m),
            e => shim_error(e),
        })
    }

    /// Codex's daemon, attached: started when no Codex runs yet (`codex app-server daemon start`), then waited for.
    /// Where the node is a systemd user service, the daemon starts in a scope of its own: started from the plugin, it
    /// would be in the node's cgroup and end with every restart of the node, leaving each Codex terminal on "Automatic
    /// reconnect failed" (sc-12674).
    async fn codex_daemon(&self) -> Result<(), String> {
        if self.codex.attached() {
            return Ok(());
        }
        let s = self.s().map_err(|e| e.message)?;
        let program = &s.program;
        let command = [program.clone(), "app-server".into(), "daemon".into(), "start".into()];
        let run = |argv: Vec<String>| {
            tokio::process::Command::new(&argv[0])
                .args(&argv[1..])
                .env("CODEX_HOME", &s.dir)
                .stdin(std::process::Stdio::null())
                .output()
        };
        let scoped = if fleetlayer_plugin::scope::in_user_service() {
            let unit = fleetlayer_plugin::scope::scope_unit("codex-daemon");
            match run(fleetlayer_plugin::scope::scope_command(&unit, &command)).await {
                Ok(out) if out.status.success() => Some(out),
                Ok(out) => {
                    tracing::warn!(
                        "starting Codex's daemon in a scope of its own failed ({}); it starts in the node's service \
                         and ends when the node restarts",
                        String::from_utf8_lossy(&out.stderr).trim()
                    );
                    None
                }
                Err(e) => {
                    tracing::warn!("systemd-run: {e}; Codex's daemon starts in the node's service");
                    None
                }
            }
        } else {
            None
        };
        let out = match scoped {
            Some(out) => out,
            None => run(command.to_vec()).await.map_err(|e| format!("couldn't run {program}: {e}"))?,
        };
        if !out.status.success() {
            return Err(format!(
                "Codex's daemon didn't start: {}",
                String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("no reason given")
            ));
        }
        for _ in 0..40 {
            if self.codex.attached() {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        Err("Codex's daemon started, but Fleetlayer couldn't attach to it within 10 seconds".into())
    }

    /// The harness's own transcript file for a session, if it keeps one (OpenCode doesn't).
    fn source(&self, id: &str) -> Option<PathBuf> {
        let s = self.settings.get()?;
        match self.kind {
            // The rollout the daemon names, else the one whose name ends in the thread's ID.
            Kind::Codex => self
                .codex
                .threads
                .lock()
                .expect("threads")
                .get(id)
                .and_then(|t| t.path.clone())
                .map(PathBuf::from)
                .filter(|p| p.is_file())
                .or_else(|| {
                    let suffix = format!("-{id}.jsonl");
                    subfiles(&s.dir.join("sessions"), 3).into_iter().find(|p| file_name(p).ends_with(&suffix))
                }),
            Kind::Pi => shim::registrations(&s.state)
                .into_iter()
                .flat_map(|r| r.sessions)
                .find(|x| x.id == id)
                .and_then(|x| x.file.map(PathBuf::from))
                .filter(|p| p.is_file())
                .or_else(|| {
                    let suffix = format!("_{id}.jsonl");
                    subfiles(&s.dir.join("sessions"), 1).into_iter().find(|p| file_name(p).ends_with(&suffix))
                }),
            Kind::Gemini => self.tracked_transcript(id).or_else(|| {
                let short = id.get(..8)?;
                subfiles(&s.dir.join("tmp"), 2).into_iter().find(|p| {
                    p.parent().and_then(Path::file_name).is_some_and(|n| n == "chats")
                        && file_name(p).ends_with(&format!("-{short}.jsonl"))
                        && gemini_session_id(p).as_deref() == Some(id)
                })
            }),
            Kind::Cursor => self.tracked_transcript(id).or_else(|| {
                subfiles(&s.dir.join("projects"), 3).into_iter().find(|p| file_name(p) == format!("{id}.jsonl"))
            }),
            Kind::Agy => {
                self.tracked_transcript(id).or_else(|| Some(agy::transcript_file(&s.dir, id)).filter(|p| p.is_file()))
            }
            Kind::Opencode => None,
        }
    }

    fn tracked_transcript(&self, id: &str) -> Option<PathBuf> {
        let t = self.tracker.lock().expect("tracker");
        t.sessions.get(id)?.transcript.as_ref().map(PathBuf::from).filter(|p| p.is_file())
    }

    /// The session's transcript in `fleetlayer-jsonl`, written (again) when the harness's copy is newer.
    fn transcript(&self, id: &str) -> Result<PathBuf, RpcError> {
        let s = self.s()?;
        check_id(id)?;
        let unknown = || RpcError::new(code::UNKNOWN_SESSION, format!("no {} session {id} here", self.kind.title()));
        let out = s.state.join("transcripts").join(format!("{id}.jsonl"));
        if self.kind == Kind::Opencode {
            let fresh = std::fs::metadata(&out)
                .and_then(|m| m.modified())
                .is_ok_and(|t| t.elapsed().is_ok_and(|e| e < Duration::from_secs(5)));
            if !fresh {
                let export = opencode_export(&s.program, id).ok_or_else(unknown)?;
                transcript::write_lines(&out, &transcript::from_opencode_export(&export, id))
                    .map_err(RpcError::refused)?;
            }
            return Ok(out);
        }
        let source = self.source(id).ok_or_else(unknown)?;
        // Codex's rollout is read as it is (`codex-jsonl`).
        if self.kind == Kind::Codex {
            return Ok(source);
        }
        if transcript::stale(&source, &out) {
            let r = match self.kind {
                // A tree: only the path the session is on now.
                Kind::Pi => transcript::convert_pi(&source, &out, id),
                Kind::Gemini => transcript::convert_jsonl(&source, &out, id, transcript::from_gemini),
                Kind::Agy => agy::convert_file(&source, &out, id),
                _ => transcript::convert_jsonl(&source, &out, id, transcript::from_cursor),
            };
            r.map_err(RpcError::refused)?;
        }
        Ok(out)
    }

    /// The subagents a Codex session spawned, from its rollout's spawns and each child's own rollout.
    /// Each description is cut to `chars` characters.
    fn codex_subagents(&self, id: &str, chars: usize) -> Result<Vec<ext::Subagent>, RpcError> {
        check_id(id)?;
        let unknown = || RpcError::new(code::UNKNOWN_SESSION, format!("no Codex session {id} here"));
        let rollout = self.source(id).ok_or_else(unknown)?;
        let rfc = |t: jiff::Timestamp| t.to_string();
        Ok(codex::spawned(&rollout)
            .into_iter()
            .filter(|s| check_id(&s.id).is_ok())
            .map(|s| {
                let file = self.source(&s.id);
                let child = file.as_deref().and_then(codex::child).unwrap_or_default();
                let updated = file
                    .as_deref()
                    .and_then(|f| std::fs::metadata(f).and_then(|m| m.modified()).ok())
                    .and_then(|t| jiff::Timestamp::try_from(t).ok());
                ext::Subagent {
                    description: s.prompt.map(|p| p.chars().take(chars).collect()),
                    // Its role when it was given one, else the nickname Codex gave it.
                    kind: child.role.or(s.nickname),
                    started_at: codex::uuid7_time(&s.id).map(rfc),
                    updated_at: updated.map(rfc),
                    finished: child.finished,
                    agent_id: s.id,
                }
            })
            .collect())
    }

    /// A Codex subagent's own rollout, when it's one that session `id` spawned.
    fn subagent_transcript(&self, id: &str, agent: &str) -> Result<PathBuf, RpcError> {
        check_id(id)?;
        check_id(agent)?;
        self.source(agent)
            .filter(|p| codex::parent_of(p).as_deref() == Some(id))
            .ok_or_else(|| RpcError::new(code::UNKNOWN_SESSION, format!("no transcript for subagent {agent} of {id}")))
    }

    /// Every transcript it knows, newest first, each in `fleetlayer-jsonl`.
    fn transcripts(&self) -> Result<Vec<TranscriptFile>, RpcError> {
        let s = self.s()?;
        let ids: Vec<String> = match self.kind {
            // rollout-<when>-<thread id>.jsonl, in sessions/<year>/<month>/<day>/.
            Kind::Codex => newest(subfiles(&s.dir.join("sessions"), 3))
                .iter()
                .filter_map(|p| {
                    let stem = file_name(p).strip_suffix(".jsonl")?.strip_prefix("rollout-")?.to_string();
                    let id = stem.get(stem.len().checked_sub(36)?..)?.to_string();
                    (id.split('-').count() == 5).then_some(id)
                })
                .collect(),
            Kind::Pi => newest(subfiles(&s.dir.join("sessions"), 1))
                .iter()
                .filter_map(|p| file_name(p).strip_suffix(".jsonl")?.rsplit_once('_').map(|(_, id)| id.to_string()))
                .collect(),
            Kind::Gemini => newest(subfiles(&s.dir.join("tmp"), 2))
                .iter()
                .filter(|p| p.parent().and_then(Path::file_name).is_some_and(|n| n == "chats"))
                .filter_map(|p| gemini_session_id(p))
                .collect(),
            Kind::Cursor => newest(subfiles(&s.dir.join("projects"), 3))
                .iter()
                .filter(|p| {
                    p.parent().and_then(Path::file_name).is_some_and(|n| *n == *file_name(p).trim_end_matches(".jsonl"))
                })
                .map(|p| file_name(p).trim_end_matches(".jsonl").to_string())
                .collect(),
            Kind::Agy => agy::transcript_ids(&s.dir),
            // OpenCode keeps no files of its own: the copies made so far, and the sessions running now.
            Kind::Opencode => {
                let mut ids: Vec<String> = shim::registrations(&s.state)
                    .into_iter()
                    .flat_map(|r| r.sessions.into_iter().map(|x| x.id))
                    .collect();
                ids.extend(
                    newest(subfiles(&s.state.join("transcripts"), 0))
                        .iter()
                        .filter_map(|p| file_name(p).strip_suffix(".jsonl").map(str::to_string)),
                );
                ids
            }
        };
        let running: HashSet<String> = if self.kind == Kind::Opencode {
            shim::registrations(&s.state).into_iter().flat_map(|r| r.sessions.into_iter().map(|x| x.id)).collect()
        } else {
            HashSet::new()
        };
        let mut seen = HashSet::new();
        let mut out = vec![];
        for id in ids.into_iter().filter(|i| check_id(i).is_ok() && seen.insert(i.clone())).take(TRANSCRIPTS_MAX) {
            // An OpenCode copy is exported again only for a session running now: an export takes most of a second.
            let path = if self.kind == Kind::Opencode && !running.contains(&id) {
                Some(s.state.join("transcripts").join(format!("{id}.jsonl"))).filter(|p| p.is_file()).ok_or(())
            } else {
                self.transcript(&id).map_err(drop)
            };
            if let Ok(path) = path {
                // A Codex subagent's rollout is its parent's, under its own agentId.
                let parent = if self.kind == Kind::Codex { codex::parent_of(&path) } else { None };
                let (session_id, agent_id) = match parent {
                    Some(p) if check_id(&p).is_ok() => (p, Some(id)),
                    _ => (id, None),
                };
                out.push(TranscriptFile {
                    session_id,
                    agent_id,
                    path: path.to_string_lossy().into_owned(),
                    format: self.kind.transcript_format().into(),
                });
            }
        }
        Ok(out)
    }

    /// Where a stored session worked.
    fn locate(&self, id: &str) -> Option<String> {
        let s = self.settings.get()?;
        check_id(id).ok()?;
        match self.kind {
            Kind::Pi => first_value(&self.source(id)?, "cwd"),
            // The rollout's first line: {"type":"session_meta","payload":{"cwd",…}}.
            Kind::Codex => {
                if let Some(cwd) = self.codex.threads.lock().expect("threads").get(id).and_then(|t| t.cwd.clone()) {
                    return Some(cwd);
                }
                use std::io::BufRead;
                let mut first = String::new();
                std::io::BufReader::new(std::fs::File::open(self.source(id)?).ok()?).read_line(&mut first).ok()?;
                serde_json::from_str::<Value>(&first).ok()?["payload"]["cwd"].as_str().map(str::to_string)
            }
            Kind::Opencode => opencode_export(&s.program, id)?["info"]["directory"].as_str().map(str::to_string),
            Kind::Agy => self
                .tracker
                .lock()
                .expect("tracker")
                .sessions
                .get(id)
                .and_then(|t| t.cwd.clone())
                .or_else(|| agy::workspace_of(&s.dir, id)),
            Kind::Gemini | Kind::Cursor => {
                if let Some(cwd) = self.tracker.lock().expect("tracker").sessions.get(id).and_then(|t| t.cwd.clone()) {
                    return Some(cwd);
                }
                // Gemini CLI writes the project's root beside its chats: tmp/<project>/.project_root.
                let src = self.source(id)?;
                let root = std::fs::read_to_string(src.parent()?.parent()?.join(".project_root")).ok()?;
                Some(root.trim().to_string()).filter(|r| r.starts_with('/'))
            }
        }
    }

    /// Get `cwd` ready for a session nobody is watching start: trust the folder where the harness asks. `undo` takes
    /// back what an earlier prepare of that folder added (the session didn't open).
    ///
    /// Only entries this plugin added are ever removed: each is recorded in `trusted.json` in the state folder, so a
    /// failed start and `install: false` take back exactly those and never a folder the person trusted themselves.
    /// True when this call added the folder's trust (the node then asks for the undo only if the open fails).
    fn prepare(&self, cwd: &str, undo: bool) -> Result<bool, String> {
        let s = self.settings.get().ok_or("initialize first")?;
        if undo {
            return self.untrust(Some(cwd)).map(|()| false);
        }
        if self.kind == Kind::Opencode {
            return Ok(false); // OpenCode doesn't ask
        }
        let _one = trust_lock();
        // pi's trust covers every folder below (the nearest trusted folder wins) and Gemini CLI's TRUST_FOLDER its
        // subfolders: trusting `/` or the home folder would trust every project in it, and pi would run their code.
        // Codex's covers a Git repository from its root, and agy's trusted workspaces their subfolders: never one that
        // big either.
        if matches!(self.kind, Kind::Pi | Kind::Gemini | Kind::Codex | Kind::Agy) {
            narrow_enough(cwd, &s.home)?;
        }
        ours_alone(cwd, &s.home)?;
        let added = match self.kind {
            Kind::Pi => add_key(&s.dir.join("trust.json"), cwd, Value::Bool(true))?,
            Kind::Gemini => add_key(&s.dir.join("trustedFolders.json"), cwd, json!("TRUST_FOLDER"))?,
            // Cursor's CLI checks for `projects/<folder as a slug>/.workspace-trusted`, for that folder only.
            Kind::Cursor => {
                let marker = s.dir.join("projects").join(cursor_slug(cwd)).join(".workspace-trusted");
                if marker.exists() {
                    false
                } else {
                    let body = json!({"trustedAt": jiff::Timestamp::now().to_string(), "workspacePath": cwd,
                        "trustMethod": "cli-flag"});
                    files::write_atomic(&marker, body.to_string().as_bytes())?;
                    true
                }
            }
            Kind::Codex => codex_trust(&s.dir.join("config.toml"), cwd)?,
            Kind::Agy => agy::trust(&s.dir, cwd)?,
            Kind::Opencode => false,
        };
        if added {
            let mut list = self.trusted();
            if !list.iter().any(|d| d == cwd) {
                list.push(cwd.to_string());
            }
            files::write_atomic(&s.state.join("trusted.json"), &serde_json::to_vec(&list).map_err(|e| e.to_string())?)?;
        }
        Ok(added)
    }

    /// The folders this plugin trusted (`trusted.json`).
    /// Whether the harness already trusts `cwd`, as `prepare` would leave it, writing nothing. A harness with no trust
    /// of its own (OpenCode) trusts nothing: a start from a control plane the node doesn't trust is refused for it.
    fn trusts(&self, cwd: &str) -> Result<bool, String> {
        let s = self.settings.get().ok_or("initialize first")?;
        Ok(match self.kind {
            // OpenCode doesn't ask: it loads any folder's project config, so it never vouches for one.
            Kind::Opencode => false,
            Kind::Pi => json_key(&s.dir.join("trust.json"), cwd)? == Some(Value::Bool(true)),
            Kind::Gemini => json_key(&s.dir.join("trustedFolders.json"), cwd)? == Some(json!("TRUST_FOLDER")),
            Kind::Cursor => s.dir.join("projects").join(cursor_slug(cwd)).join(".workspace-trusted").exists(),
            Kind::Agy => agy::trusts(&s.dir, cwd)?,
            Kind::Codex => {
                let file = s.dir.join("config.toml");
                match std::fs::read_to_string(&file) {
                    Ok(t) => codex_trust_level(&t, cwd)? == Some(Some("trusted".into())),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
                    Err(e) => return Err(format!("reading {}: {e}", file.display())),
                }
            }
        })
    }

    fn trusted(&self) -> Vec<String> {
        let Some(s) = self.settings.get() else { return vec![] };
        std::fs::read(s.state.join("trusted.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    /// Take back the trust this plugin added: for `only` that folder, else every folder it trusted.
    fn untrust(&self, only: Option<&str>) -> Result<(), String> {
        let s = self.settings.get().ok_or("initialize first")?;
        let _one = trust_lock();
        let list = self.trusted();
        let (gone, kept): (Vec<String>, Vec<String>) = list.into_iter().partition(|d| only.is_none_or(|o| o == d));
        if gone.is_empty() {
            return Ok(());
        }
        for dir in &gone {
            match self.kind {
                Kind::Codex => codex_untrust(&s.dir.join("config.toml"), dir)?,
                Kind::Pi => remove_key(&s.dir.join("trust.json"), dir, &Value::Bool(true))?,
                Kind::Gemini => remove_key(&s.dir.join("trustedFolders.json"), dir, &json!("TRUST_FOLDER"))?,
                Kind::Cursor => {
                    files::remove(&s.dir.join("projects").join(cursor_slug(dir)).join(".workspace-trusted"))?;
                }
                Kind::Agy => agy::untrust(&s.dir, dir)?,
                Kind::Opencode => {}
            }
        }
        files::write_atomic(&s.state.join("trusted.json"), &serde_json::to_vec(&kept).map_err(|e| e.to_string())?)
    }

    /// Put the shim or the hooks in place (or take them out), where the harness is installed.
    fn install(&self, exe: Option<&Path>) -> Result<bool, String> {
        let s = self.settings.get().ok_or("initialize first")?;
        // the harness isn't set up for this user (yet); `~/.gemini` alone may be Gemini CLI's
        if !s.dir.is_dir() || (self.kind == Kind::Agy && !s.dir.join("antigravity-cli").is_dir()) {
            return Ok(false);
        }
        match self.kind {
            // Nothing to install: the plugin attaches to Codex's own daemon. `install: false` still takes back the
            // folders it trusted.
            Kind::Codex => {
                if !s.install {
                    self.untrust(None)?;
                }
                Ok(false)
            }
            Kind::Pi | Kind::Opencode => {
                let (file, body) = match self.kind {
                    Kind::Pi => (s.dir.join("extensions/fleetlayer.ts"), PI_SHIM),
                    _ => (s.dir.join("plugins/fleetlayer.js"), OPENCODE_SHIM),
                };
                if s.install {
                    files::ensure_file(&file, body)
                } else {
                    self.untrust(None)?;
                    files::remove(&file)
                }
            }
            Kind::Gemini | Kind::Cursor | Kind::Agy => {
                let command = match (s.install, exe) {
                    (false, _) => {
                        self.untrust(None)?;
                        None
                    }
                    (true, Some(exe)) => Some(hooks::command(exe, &s.home, self.kind)),
                    (true, None) => return Err("can't tell where fleetlayer-harness is, so no hooks".into()),
                };
                if self.kind == Kind::Gemini {
                    hooks::edit_gemini(&s.dir.join("settings.json"), command.as_deref())
                } else if self.kind == Kind::Agy {
                    hooks::edit_agy(&s.dir.join("config/hooks.json"), command.as_deref())
                } else {
                    hooks::edit_cursor(&s.dir.join("hooks.json"), command.as_deref())
                }
            }
        }
    }
}

/// A folder whose trust wouldn't cover more than its own projects: not `/`, the home folder or any folder above it.
fn narrow_enough(cwd: &str, home: &Path) -> Result<(), String> {
    let real = std::fs::canonicalize(cwd).unwrap_or_else(|_| PathBuf::from(cwd));
    let home = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    if real.parent().is_none() || home.starts_with(&real) {
        return Err(format!(
            "won't trust {cwd} for every project below it: start the session in a project's own folder"
        ));
    }
    Ok(())
}

/// A folder this user alone controls: owned by the node's user (the home folder's owner), not writable by everyone,
/// no sticky bit (`/tmp`, `/var/tmp`, `/dev/shm`, `/Users/Shared`). Trusting a folder other users can write to would
/// let them put in it what the harness then runs as this user.
fn ours_alone(cwd: &str, home: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let me = std::fs::metadata(home).map_err(|e| format!("reading {}: {e}", home.display()))?.uid();
    let m = std::fs::metadata(cwd).map_err(|e| format!("reading {cwd}: {e}"))?;
    if m.uid() != me {
        return Err(format!("won't trust {cwd}: another user owns it"));
    }
    if m.mode() & 0o1002 != 0 {
        return Err(format!("won't trust {cwd}: other users can write in it (a shared folder such as /tmp)"));
    }
    Ok(())
}

/// One trust edit at a time in this plugin: each reads the harness's file (Codex's `config.toml`, `trusted.json`) and
/// writes it back whole, so two starts at once (two sessions opening in the same second) would each write a copy
/// without the other's folder.
fn trust_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The table Codex keeps a folder's trust in (`~/.codex/config.toml`), as Codex itself writes it.
fn codex_block(dir: &str) -> String {
    let key = dir.replace('\\', "\\\\").replace('"', "\\\"");
    format!("[projects.\"{key}\"]\ntrust_level = \"trusted\"\n")
}

/// What `config.toml` says of `dir`'s trust: None for no table, Some(None) for a table without `trust_level`.
fn codex_trust_level(text: &str, dir: &str) -> Result<Option<Option<String>>, String> {
    let t: toml::Table = text.parse().map_err(|e| format!("Codex's config.toml isn't valid TOML: {e}"))?;
    Ok(t.get("projects")
        .and_then(|p| p.get(dir))
        .map(|d| d.get("trust_level").and_then(|l| l.as_str()).map(str::to_string)))
}

/// Trust `dir` for Codex: `[projects."<dir>"] trust_level = "trusted"` added to the end of its `config.toml`, the rest
/// of the file left as it is (comments and order included). True when this call added it; false when the file already
/// says anything of the folder's trust (the person's answer, "untrusted" included, stays theirs).
fn codex_trust(file: &Path, dir: &str) -> Result<bool, String> {
    let mut text = match std::fs::read_to_string(file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("reading {}: {e}", file.display())),
    };
    match codex_trust_level(&text, dir)? {
        Some(Some(_)) => return Ok(false),
        Some(None) => {
            return Err(format!(
                "{} has a [projects.\"{dir}\"] table without trust_level: set it there (trust_level = \"trusted\")",
                file.display()
            ));
        }
        None => {}
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    if !text.is_empty() {
        text.push('\n');
    }
    text.push_str(&codex_block(dir));
    if codex_trust_level(&text, dir)? != Some(Some("trusted".into())) {
        return Err(format!("couldn't add {dir}'s trust to {}", file.display()));
    }
    files::write_atomic(file, text.as_bytes())?;
    Ok(true)
}

/// Take back the trust `codex_trust` added for `dir`: its table, only while it's still exactly as written (nothing
/// added to it, the level not changed). A file left empty is removed.
fn codex_untrust(file: &Path, dir: &str) -> Result<(), String> {
    let Ok(text) = std::fs::read_to_string(file) else { return Ok(()) };
    let block = codex_block(dir);
    let mut lines: Vec<&str> = text.split_inclusive('\n').collect();
    let first = block.lines().next().expect("a header");
    let Some(at) = lines.iter().position(|l| l.trim_end() == first) else { return Ok(()) };
    let ours = lines.get(at + 1).is_some_and(|l| l.trim_end() == "trust_level = \"trusted\"")
        && lines[at + 2..].iter().find(|l| !l.trim().is_empty()).is_none_or(|l| l.trim_start().starts_with('['));
    if !ours {
        return Ok(());
    }
    let mut from = at;
    if from > 0 && lines[from - 1].trim().is_empty() {
        from -= 1; // the blank line written before it
    }
    lines.drain(from..at + 2);
    let left = lines.concat();
    if codex_trust_level(&left, dir)?.is_some() {
        return Ok(());
    }
    if left.trim().is_empty() {
        return files::remove(file).map(|_| ());
    }
    files::write_atomic(file, left.as_bytes())
}

/// Set `key` to `value` in a JSON object file, unless it's already that. True when it was added (or changed).
fn add_key(file: &Path, key: &str, value: Value) -> Result<bool, String> {
    let mut added = false;
    files::edit_json(file, |r| {
        if r.get(key) != Some(&value) {
            r.insert(key.into(), value);
            added = true;
        }
        Ok(())
    })?;
    Ok(added)
}

/// `key`'s value in a JSON object file; none when the file or the key is missing.
fn json_key(file: &Path, key: &str) -> Result<Option<Value>, String> {
    match std::fs::read(file) {
        Ok(b) => {
            let v: Value = serde_json::from_slice(&b).map_err(|e| format!("{} isn't JSON: {e}", file.display()))?;
            Ok(v.get(key).cloned())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("reading {}: {e}", file.display())),
    }
}

/// Remove `key` from a JSON object file if it still holds `value` (the person may have changed it since). A file left
/// empty by it is deleted (the plugin may have created it).
fn remove_key(file: &Path, key: &str, value: &Value) -> Result<(), String> {
    if !file.exists() {
        return Ok(());
    }
    let mut empty = false;
    files::edit_json(file, |r| {
        if r.get(key) == Some(value) {
            r.remove(key);
            empty = r.is_empty();
        }
        Ok(())
    })?;
    if empty {
        files::remove(file)?;
    }
    Ok(())
}

/// Session IDs name files here, so only plain ones: letters, digits, `-` and `_`.
fn check_id(id: &str) -> Result<(), RpcError> {
    if (1..=128).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        Ok(())
    } else {
        Err(RpcError::invalid_params(format!("{id:?} isn't a session ID")))
    }
}

fn file_name(p: &Path) -> &str {
    p.file_name().and_then(|n| n.to_str()).unwrap_or("")
}

/// The `.jsonl` files `depth` folders below `dir`.
fn subfiles(dir: &Path, depth: usize) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else { return vec![] };
    let mut out = vec![];
    for e in entries.flatten() {
        let p = e.path();
        if depth == 0 {
            if p.extension().is_some_and(|x| x == "jsonl") && p.is_file() {
                out.push(p);
            }
        } else if p.is_dir() {
            out.extend(subfiles(&p, depth - 1));
        }
    }
    out
}

fn newest(mut files: Vec<PathBuf>) -> Vec<PathBuf> {
    let modified = |p: &PathBuf| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    files.sort_by_key(|p| std::cmp::Reverse(modified(p)));
    files
}

/// A string field of a JSONL file's first line.
fn first_value(path: &Path, key: &str) -> Option<String> {
    use std::io::BufRead;
    let mut first = String::new();
    std::io::BufReader::new(std::fs::File::open(path).ok()?).read_line(&mut first).ok()?;
    serde_json::from_str::<Value>(&first).ok()?.get(key)?.as_str().map(str::to_string)
}

fn gemini_session_id(chat: &Path) -> Option<String> {
    first_value(chat, "sessionId")
}

/// Cursor's folder name for a project: the path with each run of other characters as one `-`, trimmed.
fn cursor_slug(path: &str) -> String {
    let mut out = String::new();
    for c in path.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

/// A Codex thread's model as Fleetlayer shows it (`gpt-6.3-astra` as `GPT-6.3-Astra`, as Codex's own status line
/// shows it), so a Codex session's row names its model as a Claude Code one does (sc-12674).
fn codex_model(id: &str) -> fleetlayer_protocol::ext::SessionModel {
    let name = id
        .split('-')
        .map(|w| match w {
            "gpt" | "o" => w.to_uppercase(),
            _ => {
                let mut c = w.chars();
                c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
            }
        })
        .collect::<Vec<String>>()
        .join("-");
    fleetlayer_protocol::ext::SessionModel { name, id: Some(id.to_string()), value: None }
}

/// `opencode export <id>`, run for a moment with no input.
fn opencode_export(program: &str, id: &str) -> Option<Value> {
    let mut child = std::process::Command::new(program)
        .args(["export", id])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = std::io::Read::read_to_end(&mut stdout, &mut buf);
        buf
    });
    let started = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() < Duration::from_secs(20) => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let out = reader.join().ok()?;
    // Some versions print a line or two before the JSON.
    let start = out.iter().position(|b| *b == b'{')?;
    serde_json::from_slice::<Value>(&out[start..]).ok().filter(|v| v["info"]["id"] == id)
}

/// A shim's prompt as the protocol has it.
fn to_prompt(v: &Value, at: jiff::Timestamp) -> Option<BlockedPrompt> {
    let id = v["id"].as_str()?.to_string();
    let kind = match v["kind"].as_str()? {
        "permission" => PromptKind::Permission,
        "plan" => PromptKind::Plan,
        _ => PromptKind::Question,
    };
    let options_of = |v: &Value| -> Vec<PromptOption> {
        v.as_array()
            .into_iter()
            .flatten()
            .filter_map(|o| {
                Some(PromptOption {
                    n: u32::try_from(o["n"].as_u64()?).ok()?,
                    label: o["label"].as_str()?.into(),
                    description: o["description"].as_str().map(str::to_string),
                    preview: None,
                })
            })
            .collect()
    };
    let questions = v["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|q| PromptQuestion {
            header: q["header"].as_str().unwrap_or("").into(),
            question: q["question"].as_str().unwrap_or("").into(),
            multi_select: q["multiSelect"].as_bool().unwrap_or(false),
            options: options_of(&q["options"]),
            // The option that takes free text (pi's input dialog: the only one).
            other: q["other"].as_u64().and_then(|n| u32::try_from(n).ok()),
        })
        .collect();
    // A permission's or a plan's choices, when the shim knows them (pi's confirm: Yes, No).
    let options = options_of(&v["options"]);
    let tool = v.get("tool").filter(|t| t.is_object()).map(|t| PromptTool {
        name: t["name"].as_str().unwrap_or("tool").into(),
        input: capped(&t["input"]),
        ..Default::default()
    });
    Some(BlockedPrompt {
        id,
        kind,
        at,
        source: "hook".into(),
        questions,
        tool,
        plan: v["plan"].as_str().map(str::to_string),
        options_from: (!options.is_empty()).then(|| "hook".to_string()),
        options,
        asked_by: None,
        warning: None,
        tool_use_id: None,
        keeps_working: false,
    })
}

fn capped(input: &Value) -> Value {
    const MAX: usize = 2048;
    let text = input.to_string();
    if text.len() <= MAX {
        return input.clone();
    }
    let mut end = MAX - 64;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    json!({"truncated": true, "preview": &text[..end]})
}

fn prompt_update(peer: &Peer, session: &str, prompt: Option<BlockedPrompt>) {
    meta_update(peer, session, SessionMeta { prompt: Some(prompt), ..Default::default() });
}

/// A shim's queue as the protocol has it: `[{text, at}]`, oldest first.
fn to_queued(q: &[Value]) -> Vec<ext::QueuedMessage> {
    q.iter()
        .filter_map(|m| {
            Some(ext::QueuedMessage {
                text: m["text"].as_str()?.to_string(),
                at: m["at"].as_str()?.parse().ok()?,
                from: None,
                message_id: None,
            })
        })
        .collect()
}

/// What changed about a session, as a `session_info_update`.
fn meta_update(peer: &Peer, session: &str, meta: SessionMeta) {
    let n = SessionNotification {
        session_id: session.to_string(),
        update: SessionUpdate::Info(SessionInfoUpdate {
            session_update: SessionInfoTag::SessionInfoUpdate,
            title: None,
            updated_at: None,
            meta: Some(ext::meta_with(meta_key::SESSION, &meta)),
        }),
    };
    peer.notify(acp::method::SESSION_UPDATE, &n);
}

fn shim_error(e: shim::DeliverError) -> RpcError {
    match e {
        shim::DeliverError::Gone(m) => RpcError::not_here(m),
        shim::DeliverError::NoChannel(m) => RpcError::new(code::NO_CHANNEL, m),
        shim::DeliverError::Failed(m) => RpcError::refused(m),
        shim::DeliverError::Unsure(m) => RpcError::internal(m),
    }
}

fn report_status(plugin: &Plugin, peer: &Peer) {
    let mut problem = plugin.problem.lock().expect("problem").clone();
    // A pi whose dialogs the shim couldn't take over still runs, but its prompts can't be answered from elsewhere.
    if problem.is_none() && plugin.kind == Kind::Pi {
        let regs = plugin.s().map(|s| shim::registrations(&s.state)).unwrap_or_default();
        if let Some(r) = regs.iter().find(|r| r.ui.as_deref() == Some("unwrappable")) {
            problem = Some(format!(
                "pi (process {}) doesn't let Fleetlayer's extension take over its dialogs, so their prompts show but \
                 can't be answered from elsewhere: this pi version may need a newer Fleetlayer",
                r.pid
            ));
        }
    }
    let sessions = plugin.sessions().map(|s| s.len()).unwrap_or(0);
    let mut detail = json!({"sessions": sessions});
    if let Some(w) = plugin.codex_restart.lock().expect("codex_restart").clone() {
        detail["codexSignin"] = json!(w);
    }
    peer.notify(ext::method::PLUGIN_STATUS, &PluginStatusReport { problem, detail });
}

/// Codex's daemon reads its sign-in only when it starts. When ai-auth signs this machine's Codex in or out,
/// it touches `~/.local/state/fleetlayer/codex-signin-changed`; then the daemon is restarted, at once when no thread is
/// working or waiting on the person, else once none is (the status says so meanwhile). An open TUI reconnects by
/// itself. A daemon that isn't running reads the new sign-in when it next starts.
async fn watch_codex_signin(plugin: Arc<Plugin>, peer: Peer) {
    let Ok(s) = plugin.s() else { return };
    let signal = s.home.join(".local/state/fleetlayer/codex-signin-changed");
    let seen_file = s.state.join("codex-signin-seen");
    while !peer.is_closed() {
        tokio::time::sleep(Duration::from_secs(5)).await;
        let Ok(changed) = std::fs::read_to_string(&signal) else { continue };
        if std::fs::read_to_string(&seen_file).ok().as_deref() == Some(changed.as_str()) {
            continue;
        }
        let busy = plugin.codex.attached()
            && plugin.codex.threads.lock().expect("threads").values().any(|t| {
                t.waiting.is_some()
                    || t.turn_id.is_some()
                    || matches!(t.status, ext::Status::Working | ext::Status::Blocked)
            });
        if busy {
            let mut w = plugin.codex_restart.lock().expect("codex_restart");
            if w.is_none() {
                *w = Some("Codex's sign-in changed: its daemon restarts once no thread is working".into());
                drop(w);
                tracing::info!("Codex's sign-in changed; waiting for its threads before restarting its daemon");
                report_status(&plugin, &peer);
            }
            continue;
        }
        if plugin.codex.attached() {
            let stopped = tokio::process::Command::new(&s.program)
                .args(["app-server", "daemon", "stop"])
                .env("CODEX_HOME", &s.dir)
                .stdin(std::process::Stdio::null())
                .output()
                .await;
            if let Err(e) = &stopped {
                tracing::warn!("stopping Codex's daemon for its new sign-in: {e}");
            }
            // Detached once the connection closes; then started again with the new sign-in.
            for _ in 0..40 {
                if !plugin.codex.attached() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            if let Err(e) = plugin.codex_daemon().await {
                tracing::warn!("starting Codex's daemon again: {e}");
                continue;
            }
            tracing::info!("restarted Codex's daemon for its new sign-in");
        }
        if let Err(e) = std::fs::write(&seen_file, &changed) {
            tracing::warn!("remembering Codex's sign-in change: {e}");
        }
        if plugin.codex_restart.lock().expect("codex_restart").take().is_some() {
            report_status(&plugin, &peer);
        }
    }
}

/// Keep the shim or hooks installed (something may rewrite the harness's settings), every five minutes.
async fn keep_installed(plugin: Arc<Plugin>, peer: Peer) {
    let exe = std::env::current_exe().and_then(std::fs::canonicalize).ok();
    while !peer.is_closed() {
        let p = plugin.clone();
        let exe = exe.clone();
        let result = tokio::task::spawn_blocking(move || p.install(exe.as_deref())).await.unwrap_or(Ok(false));
        match &result {
            Ok(true) => tracing::info!("{}: installed (or took out) Fleetlayer's shim or hooks", plugin.kind.name()),
            Ok(false) => {}
            Err(e) => tracing::warn!("{}: {e}", plugin.kind.name()),
        }
        *plugin.problem.lock().expect("problem") = result.err();
        report_status(&plugin, &peer);
        tokio::time::sleep(Duration::from_secs(300)).await;
    }
}

/// Follow the shims: watch each agent's socket for what its sessions wait on, and say when the set of sessions changes.
async fn follow_shims(plugin: Arc<Plugin>, peer: Peer) {
    let watching: Arc<Mutex<HashSet<u32>>> = Arc::default();
    let mut last: Option<BTreeSet<String>> = None;
    while !peer.is_closed() {
        let Ok(s) = plugin.s() else { return };
        let regs = shim::registrations(&s.state);
        let now: BTreeSet<String> = regs.iter().flat_map(|r| r.sessions.iter().map(|x| x.id.clone())).collect();
        if last.as_ref().is_some_and(|l| *l != now) {
            peer.notify(ext::method::SESSIONS_CHANGED, &json!({}));
            report_status(&plugin, &peer);
        }
        last = Some(now);
        for reg in regs {
            if !watching.lock().expect("watching").insert(reg.pid) {
                continue;
            }
            let (plugin, peer, watching) = (plugin.clone(), peer.clone(), watching.clone());
            tokio::spawn(async move {
                let mut mine: HashSet<String> = HashSet::new();
                let _ = shim::watch(&reg.socket, |states| {
                    let now = jiff::Timestamp::now();
                    for st in states {
                        mine.insert(st.id.clone());
                        let mut update = SessionMeta::default();
                        {
                            let mut prompts = plugin.prompts.lock().expect("prompts");
                            let old = prompts.get(&st.id).cloned();
                            let new = st.prompt.and_then(|p| {
                                // The same prompt keeps the moment it appeared.
                                let at = old
                                    .as_ref()
                                    .filter(|o| Some(o.id.as_str()) == p["id"].as_str())
                                    .map_or(now, |o| o.at);
                                to_prompt(&p, at)
                            });
                            if new != old {
                                match &new {
                                    Some(n) => prompts.insert(st.id.clone(), n.clone()),
                                    None => prompts.remove(&st.id),
                                };
                                update.prompt = Some(new);
                            }
                        }
                        if let Some(q) = st.queued.map(|q| to_queued(&q)) {
                            let mut queues = plugin.queues.lock().expect("queues");
                            if queues.get(&st.id) != Some(&q) {
                                queues.insert(st.id.clone(), q.clone());
                                update.queued = Some(q);
                            }
                        }
                        if let Some(t) = st.turn.and_then(|t| serde_json::from_value::<ext::Turn>(t).ok()) {
                            let mut turns = plugin.turns.lock().expect("turns");
                            if turns.get(&st.id) != Some(&t) {
                                turns.insert(st.id.clone(), t.clone());
                                update.turn = Some(t);
                            }
                        }
                        if update != SessionMeta::default() {
                            meta_update(&peer, &st.id, update);
                        }
                    }
                })
                .await;
                let mut prompts = plugin.prompts.lock().expect("prompts");
                let (mut queues, mut turns) =
                    (plugin.queues.lock().expect("queues"), plugin.turns.lock().expect("turns"));
                for s in mine {
                    prompts.remove(&s);
                    queues.remove(&s);
                    turns.remove(&s);
                }
                watching.lock().expect("watching").remove(&reg.pid);
            });
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

/// pi's token counts (`pi.tokens`), from its session files, every five minutes while they change: one reading per
/// provider (pi names no account for an API key), its totals since this plugin started counting.
async fn pi_tokens(plugin: Arc<Plugin>, peer: Peer) {
    let Ok(s) = plugin.s() else { return };
    let sessions = s.dir.join("sessions");
    let since = jiff::Timestamp::now();
    let mut counted = usage::PiTokens::default();
    while !peer.is_closed() {
        let (c, dir) = (std::mem::take(&mut counted), sessions.clone());
        let (c, changed) = tokio::task::spawn_blocking(move || {
            let mut c = c;
            let changed = c.scan(&dir);
            (c, changed)
        })
        .await
        .unwrap_or_default();
        counted = c;
        if changed {
            let readings = counted
                .totals()
                .iter()
                .map(|(provider, models)| usage::tokens_reading("pi", provider, since, models))
                .collect();
            peer.notify(ext::method::READING_PUBLISH, &ext::Readings { readings });
        }
        tokio::time::sleep(Duration::from_secs(5 * 60)).await;
    }
}

/// Follow Codex's app-server daemon: attach whenever it's running (a Codex TUI starts it), and say what changes.
async fn follow_codex(plugin: Arc<Plugin>, peer: Peer) {
    let Ok(s) = plugin.s() else { return };
    let path = codex::socket(&s.dir);
    let version = env!("CARGO_PKG_VERSION");
    let mut said = None::<String>;
    while !peer.is_closed() {
        if path.exists() {
            let (p, pe) = (plugin.clone(), peer.clone());
            let r = plugin
                .codex
                .follow(&path, version, move |c| match c {
                    codex::Change::Sessions => {
                        pe.notify(ext::method::SESSIONS_CHANGED, &json!({}));
                    }
                    codex::Change::Prompt(t) => {
                        let prompt = p.codex.threads.lock().expect("threads").get(&t).and_then(codex::Thread::prompt);
                        prompt_update(&pe, &t, prompt);
                    }
                    codex::Change::Readings(readings) => {
                        pe.notify(ext::method::READING_PUBLISH, &ext::Readings { readings });
                    }
                    codex::Change::Queued(t) => {
                        let queued = p.codex.threads.lock().expect("threads").get(&t).map(codex::Thread::messages);
                        meta_update(&pe, &t, SessionMeta { queued, ..Default::default() });
                    }
                    codex::Change::Turn(t) => {
                        let turn = p.codex.threads.lock().expect("threads").get(&t).and_then(|x| x.turn.clone());
                        meta_update(&pe, &t, SessionMeta { turn, ..Default::default() });
                    }
                })
                .await;
            if let Err(e) = r {
                // Logged once per kind of failure, not every few seconds while Codex isn't running.
                if said.as_deref() != Some(e.as_str()) {
                    tracing::info!("codex: {e}");
                    said = Some(e);
                }
            }
            plugin.codex.threads.lock().expect("threads").clear();
            peer.notify(ext::method::SESSIONS_CHANGED, &json!({}));
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

/// Look for Codex TUIs that run their agent in-process every few seconds (`codex_local`), and say when they start,
/// end, or start or finish a turn.
async fn follow_codex_local(plugin: Arc<Plugin>, peer: Peer) {
    let Ok(s) = plugin.s() else { return };
    let dir = s.dir.clone();
    let mut missed = std::collections::HashMap::new();
    while !peer.is_closed() {
        // The threads the daemon lists: one it has loaded but left quiet, which a TUI resumed in-process, is listed
        // from its rollout instead.
        let served: HashSet<String> = plugin.codex.listed().into_iter().map(|(id, _)| id).collect();
        let d = dir.clone();
        let served2 = served.clone();
        let (found, tuis) =
            tokio::task::spawn_blocking(move || codex_local::scan(&d, &served2)).await.unwrap_or_default();
        // A quiet thread a TUI still shows stays listed (sc-13363); one whose TUI quit drops off once it's quiet.
        plugin.codex.set_tuis(tuis);
        let listed: HashSet<String> = plugin.codex.listed().into_iter().map(|(id, _)| id).collect();
        let local_changed = {
            let mut held = plugin.codex_local.lock().expect("codex_local");
            let found = codex_local::keep_missed(&held, found, &served, &mut missed);
            let changed = *held != found;
            *held = found;
            changed
        };
        if local_changed || listed != served {
            peer.notify(ext::method::SESSIONS_CHANGED, &json!({}));
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

/// Listen for the hooks, and say when sessions start, end or change what they wait on.
async fn follow_hooks(plugin: Arc<Plugin>, peer: Peer) {
    let Ok(s) = plugin.s() else { return };
    let path = hooks::socket_path(&s.state);
    let saved = s.state.join("sessions.json");
    if let Err(e) = files::make_private_dir(&s.state) {
        *plugin.problem.lock().expect("problem") = Some(e);
        return;
    }
    // A socket nobody answers on is left over from an earlier run.
    if path.exists() && std::os::unix::net::UnixStream::connect(&path).is_err() {
        let _ = std::fs::remove_file(&path);
    }
    let listener = match tokio::net::UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            let m = format!("can't listen for {}'s hooks on {}: {e}", plugin.kind.title(), path.display());
            tracing::warn!("{m}");
            *plugin.problem.lock().expect("problem") = Some(m);
            report_status(&plugin, &peer);
            return;
        }
    };
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    {
        let (plugin, peer) = (plugin.clone(), peer.clone());
        let saved = saved.clone();
        tokio::spawn(async move {
            while !peer.is_closed() {
                tokio::time::sleep(Duration::from_secs(5)).await;
                let mut t = plugin.tracker.lock().expect("tracker");
                if t.prune() {
                    t.save(&saved);
                    peer.notify(ext::method::SESSIONS_CHANGED, &json!({}));
                }
            }
        });
    }
    while let Ok((stream, _)) = listener.accept().await {
        let (plugin, peer, saved) = (plugin.clone(), peer.clone(), saved.clone());
        tokio::spawn(async move {
            use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
            let mut line = String::new();
            let (read, mut write) = stream.into_split();
            let mut r = tokio::io::BufReader::new(read).take(4 << 20);
            if r.read_line(&mut line).await.is_err() {
                return;
            }
            let Ok(v) = serde_json::from_str::<Value>(&line) else { return };
            // agy's Stop hook waits for the messages kept for its conversation, which carry the turn on.
            if plugin.kind == Kind::Agy && v["hookEventName"] == "Stop" {
                let answer = agy::stop(&mut plugin.tracker.lock().expect("tracker"), &v, &saved);
                let _ = write.write_all(format!("{answer}\n").as_bytes()).await;
                peer.notify(ext::method::SESSIONS_CHANGED, &json!({}));
                return;
            }
            let mut t = plugin.tracker.lock().expect("tracker");
            match t.event(plugin.kind, &v, jiff::Timestamp::now()) {
                hooks::Change::None => {}
                hooks::Change::Prompt(session) => {
                    let p = t.sessions.get(&session).and_then(|x| x.prompt.clone());
                    prompt_update(&peer, &session, p);
                }
                hooks::Change::Sessions => {
                    t.save(&saved);
                    peer.notify(ext::method::SESSIONS_CHANGED, &json!({}));
                }
            }
        });
    }
}

struct Shared(Arc<Plugin>);

#[async_trait]
impl Handler for Shared {
    async fn request(&self, peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
        let plugin = &self.0;
        let kind = plugin.kind;
        match method {
            acp::method::INITIALIZE => {
                let req: InitializeRequest = params(p)?;
                let node: NodeMeta = ext::get_meta(req.client_capabilities.meta.as_ref(), meta_key::NODE)
                    .map_err(RpcError::invalid_params)?
                    .ok_or_else(|| RpcError::refused("fleetlayer-harness runs under a Fleetlayer node"))?;
                let config: Config = serde_json::from_value(node.config).unwrap_or_default();
                let home = PathBuf::from(&node.home);
                let settings = Settings {
                    dir: config
                        .dir
                        .map(|d| match d.strip_prefix("~") {
                            Ok(rest) => home.join(rest),
                            Err(_) => d,
                        })
                        .unwrap_or_else(|| kind.default_dir(&home)),
                    state: files::state_dir(&home, kind.name()),
                    program: config.program.unwrap_or_else(|| match kind {
                        Kind::Codex => "codex".into(),
                        Kind::Agy => agy::program(&home),
                        _ => "opencode".into(),
                    }),
                    install: config.install.unwrap_or(true),
                    home,
                };
                if plugin.settings.set(settings).is_ok() {
                    if kind == Kind::Codex {
                        let _ = files::make_private_dir(&plugin.s()?.state);
                        tokio::spawn(follow_codex(plugin.clone(), peer.clone()));
                        tokio::spawn(follow_codex_local(plugin.clone(), peer.clone()));
                        tokio::spawn(watch_codex_signin(plugin.clone(), peer.clone()));
                    } else if matches!(kind, Kind::Cursor | Kind::Gemini | Kind::Agy) {
                        let s = plugin.s()?;
                        *plugin.tracker.lock().expect("tracker") = hooks::Tracker::load(&s.state.join("sessions.json"));
                        tokio::spawn(follow_hooks(plugin.clone(), peer.clone()));
                        if kind == Kind::Agy {
                            tokio::spawn(agy::follow_usage(s.program.clone(), s.state.clone(), peer.clone()));
                        }
                    } else {
                        let _ = files::make_private_dir(&plugin.s()?.state);
                        tokio::spawn(follow_shims(plugin.clone(), peer.clone()));
                        if kind == Kind::Pi {
                            tokio::spawn(pi_tokens(plugin.clone(), peer.clone()));
                        }
                    }
                    if kind != Kind::Codex {
                        tokio::spawn(keep_installed(plugin.clone(), peer.clone()));
                    }
                }
                let meta = PluginMeta::new(Roles {
                    harness: Some(HarnessRole {
                        harnesses: vec![kind.name().into()],
                        deliver: true,
                        transcripts: true,
                        prepare: true,
                        locate: true,
                        list: true,
                        // pi's shim takes a person's words and answers its dialogs through pi's own API.
                        say: matches!(kind, Kind::Pi | Kind::Codex),
                        answer: matches!(kind, Kind::Pi | Kind::Codex | Kind::Opencode),
                        // Codex: a start's thread is created through its daemon, then opened by its ID.
                        create: kind == Kind::Codex,
                        // Codex: a turn stops through its daemon (turn/interrupt), with or without a pane.
                        interrupt: kind == Kind::Codex,
                        // Codex: what waits in its daemon's queue is steered into the turn (send now).
                        send_now: kind == Kind::Codex,
                        hosts: false,
                        withdraw: false,
                        inbox: false,
                        capabilities: Some(kind.capabilities()),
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
                        name: format!("fleetlayer-harness-{}", kind.name()),
                        title: Some(kind.title().into()),
                        version: env!("CARGO_PKG_VERSION").into(),
                    }),
                    auth_methods: vec![],
                })
            }
            ext::method::PING => Ok(json!({})),
            acp::method::SESSION_LIST => {
                answer(&ListSessionsResponse { sessions: plugin.sessions()?, next_cursor: None })
            }
            ext::method::SESSION_DELIVER => {
                let d: Deliver = params(p)?;
                answer(&plugin.deliver(&d).await?)
            }
            ext::method::HARNESS_TRANSCRIPT => {
                let id =
                    p.get("sessionId").and_then(Value::as_str).ok_or_else(|| RpcError::invalid_params("sessionId"))?;
                if let Some(agent) = p.get("agentId").filter(|a| !a.is_null()) {
                    let agent = agent.as_str().ok_or_else(|| RpcError::invalid_params("agentId"))?.to_string();
                    if kind != Kind::Codex {
                        return Err(RpcError::new(
                            code::UNKNOWN_SESSION,
                            format!("{} has no subagent transcripts", kind.title()),
                        ));
                    }
                    let (pl, id) = (plugin.clone(), id.to_string());
                    let path = tokio::task::spawn_blocking(move || pl.subagent_transcript(&id, &agent))
                        .await
                        .map_err(|e| RpcError::internal(e.to_string()))??;
                    return answer(&json!({"path": path, "format": kind.transcript_format()}));
                }
                let (pl, id) = (plugin.clone(), id.to_string());
                let path = tokio::task::spawn_blocking(move || pl.transcript(&id))
                    .await
                    .map_err(|e| RpcError::internal(e.to_string()))??;
                answer(&json!({"path": path, "format": kind.transcript_format()}))
            }
            ext::method::HARNESS_SUBAGENTS if kind == Kind::Codex => {
                let id =
                    p.get("sessionId").and_then(Value::as_str).ok_or_else(|| RpcError::invalid_params("sessionId"))?;
                // The most characters of each description the node wants (the protocol's `words`; it redacts, then
                // cuts further).
                let chars = p.get("words").and_then(Value::as_u64).map_or(4096, |w| w.min(4096) as usize);
                let (pl, id) = (plugin.clone(), id.to_string());
                let list = tokio::task::spawn_blocking(move || pl.codex_subagents(&id, chars))
                    .await
                    .map_err(|e| RpcError::internal(e.to_string()))??;
                answer(&json!({"subagents": list}))
            }
            ext::method::HARNESS_TRANSCRIPTS => {
                let pl = plugin.clone();
                let list = tokio::task::spawn_blocking(move || pl.transcripts())
                    .await
                    .map_err(|e| RpcError::internal(e.to_string()))??;
                answer(&json!({"transcripts": list}))
            }
            // A Codex session closed (its TUI gone, or listed by this plugin alone): let go of its thread (sc-12601).
            acp::method::SESSION_CLOSE if kind == Kind::Codex => {
                let id =
                    p.get("sessionId").and_then(Value::as_str).ok_or_else(|| RpcError::invalid_params("sessionId"))?;
                if check_id(id).is_err() {
                    return Err(RpcError::invalid_params("sessionId"));
                }
                plugin.codex.release(id).await.map_err(RpcError::refused)?;
                tracing::info!(thread = %id, "let go of a closed Codex thread");
                peer.notify(ext::method::SESSIONS_CHANGED, &json!({}));
                Ok(json!({}))
            }
            ext::method::HARNESS_PREPARE => {
                let r: ext::HarnessPrepare = params(p)?;
                if r.harness != kind.name() {
                    return Ok(json!({}));
                }
                if r.check {
                    return Ok(json!({"trusted": plugin.trusts(&r.cwd).map_err(RpcError::refused)?}));
                }
                let added = plugin.prepare(&r.cwd, r.undo).map_err(RpcError::refused)?;
                let what = if r.undo { "took back the folder's trust" } else { "got the folder ready" };
                tracing::info!(cwd = %r.cwd, "{what} for {}", kind.title());
                Ok(json!({"added": added}))
            }
            ext::method::HARNESS_SAY => {
                let r: ext::HarnessSay = params(p)?;
                let said = plugin.say(&r).await?;
                tracing::info!(session = %r.session_id, done = %said.done, pictures = r.images.len(), "said as the person");
                answer(&said)
            }
            ext::method::HARNESS_CREATE => {
                let r: ext::HarnessCreate = params(p)?;
                if kind != Kind::Codex || r.harness != kind.name() {
                    return Err(RpcError::method_not_found(method));
                }
                plugin.codex_daemon().await.map_err(RpcError::refused)?;
                if let Some(id) = &r.resume {
                    if check_id(id).is_err() {
                        return Err(RpcError::invalid_params("resume"));
                    }
                    plugin.codex.give_mcp(id, r.mcp.as_ref(), &r.args).await.map_err(RpcError::refused)?;
                    plugin.record_codex_tab(id, r.name.as_deref());
                    // The node reads the list again now: the resumed session has its channel before its TUI opens.
                    peer.notify(ext::method::SESSIONS_CHANGED, &json!({}));
                    tracing::info!(thread = %id, mcp = r.mcp.is_some(), "gave a resumed Codex thread Fleetlayer's tools");
                    return answer(&ext::HarnessCreated { session_id: id.clone() });
                }
                let id = plugin
                    .codex
                    .create(&r.cwd, r.name.as_deref(), r.mcp.as_ref(), &r.args)
                    .await
                    .map_err(RpcError::refused)?;
                plugin.record_codex_tab(&id, r.name.as_deref());
                tracing::info!(thread = %id, cwd = %r.cwd, mcp = r.mcp.is_some(), "created a Codex thread for a start");
                answer(&ext::HarnessCreated { session_id: id })
            }
            // A person renamed the session's tab (sc-12754): Codex's thread is for the new tab now, so it rejoins that one.
            ext::method::HARNESS_TAB => {
                let id =
                    p.get("sessionId").and_then(Value::as_str).ok_or_else(|| RpcError::invalid_params("sessionId"))?;
                let tab = p.get("tab").and_then(Value::as_str).ok_or_else(|| RpcError::invalid_params("tab"))?;
                if kind != Kind::Codex {
                    return Err(RpcError::method_not_found(method));
                }
                if check_id(id).is_err() || ext::rename_problem(tab).is_some() {
                    return Err(RpcError::invalid_params("sessionId or tab"));
                }
                plugin.record_codex_tab(id, Some(tab));
                tracing::info!(thread = %id, %tab, "recorded a renamed Codex thread's tab");
                answer(&json!({}))
            }
            ext::method::HARNESS_INTERRUPT => {
                let id =
                    p.get("sessionId").and_then(Value::as_str).ok_or_else(|| RpcError::invalid_params("sessionId"))?;
                if kind != Kind::Codex {
                    return Err(RpcError::method_not_found(method));
                }
                plugin.codex.interrupt(id).await.map_err(|e| match e {
                    None => RpcError::new(
                        code::BUSY,
                        "Codex isn't running a turn in this thread, so there's nothing to stop",
                    ),
                    Some(m) => RpcError::refused(m),
                })?;
                tracing::info!(session = %id, "stopped a Codex turn");
                Ok(json!({}))
            }
            ext::method::HARNESS_SEND_NOW => {
                let id =
                    p.get("sessionId").and_then(Value::as_str).ok_or_else(|| RpcError::invalid_params("sessionId"))?;
                if kind != Kind::Codex {
                    return Err(RpcError::method_not_found(method));
                }
                plugin.codex.send_now(id).await.map_err(RpcError::refused)?;
                tracing::info!(session = %id, "sent a Codex thread's queue into its turn");
                Ok(json!({}))
            }
            ext::method::HARNESS_ANSWER => {
                let r: ext::HarnessAnswer = params(p)?;
                plugin.answer(&r).await?;
                tracing::info!(session = %r.session_id, prompt = %r.prompt, "answered a prompt");
                Ok(json!({}))
            }
            ext::method::HARNESS_LOCATE => {
                let id =
                    p.get("sessionId").and_then(Value::as_str).ok_or_else(|| RpcError::invalid_params("sessionId"))?;
                let (pl, idc) = (plugin.clone(), id.to_string());
                let cwd = tokio::task::spawn_blocking(move || pl.locate(&idc)).await.ok().flatten();
                let cwd = cwd.ok_or_else(|| {
                    RpcError::new(code::UNKNOWN_SESSION, format!("no {} session {id} here", kind.title()))
                })?;
                answer(&ext::Located { cwd, harness: kind.name().into() })
            }
            _ => Err(RpcError::method_not_found(method)),
        }
    }
}

fn usage() -> ! {
    eprintln!("usage: fleetlayer-harness <pi|opencode|gemini|cursor>   (a Fleetlayer node starts it as a plugin)");
    eprintln!("       fleetlayer-harness hook <gemini|cursor>        (the harness runs it as a hook)");
    std::process::exit(2);
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_env_filter(tracing_subscriber::EnvFilter::from_env("FLEETLAYER_LOG"))
        .init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["hook", h] => {
            if let Some(kind) = Kind::parse(h) {
                hooks::run_hook(kind);
            }
        }
        [h] => {
            let Some(kind) = Kind::parse(h) else { usage() };
            let plugin = Plugin {
                kind,
                settings: OnceLock::new(),
                prompts: Mutex::default(),
                queues: Mutex::default(),
                turns: Mutex::default(),
                codex: Default::default(),
                tracker: Mutex::default(),
                problem: Mutex::default(),
                codex_restart: Mutex::default(),
                codex_local: Mutex::default(),
                codex_tabs: Mutex::default(),
            };
            fleetlayer_plugin::serve_stdio(Arc::new(Shared(Arc::new(plugin)))).await;
        }
        _ => usage(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_codex_model_shows_as_codex_names_it() {
        let m = super::codex_model("gpt-6.3-astra");
        assert_eq!((m.name.as_str(), m.id.as_deref()), ("GPT-6.3-Astra", Some("gpt-6.3-astra")));
        assert_eq!(super::codex_model("gpt-6-codex-mini").name, "GPT-6-Codex-Mini");
    }

    #[test]
    fn session_ids_that_could_name_another_file_are_refused() {
        assert!(check_id("ses_dde9ed91affeWyvEuFUoS7fJMh").is_ok());
        assert!(check_id("01a22171-3f06-71e7-8170-6be23c6e3833").is_ok());
        for bad in ["", "../x", "a/b", "a b", ".."] {
            assert!(check_id(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn cursor_slugs() {
        assert_eq!(cursor_slug("/Users/a/code/my.app"), "Users-a-code-my-app");
        assert_eq!(cursor_slug("/home/x//y_z/"), "home-x-y-z");
    }

    #[test]
    fn a_pi_takes_a_say_and_answers_unless_its_shim_is_older_or_couldnt_wrap_its_dialogs() {
        let reg = |ui: Option<&str>| shim::Registration {
            protocol: shim::PROTOCOL,
            pid: 1,
            socket: "/x.sock".into(),
            address: None,
            sessions: vec![],
            ui: ui.map(str::to_string),
        };
        let full = Kind::Pi.capabilities();
        let say = full.say.as_ref().unwrap();
        assert_eq!((say.while_working, say.pictures.is_some()), (ext::WhileWorking::Steer, true));
        assert!(full.prompts.as_ref().unwrap().answer.as_ref().is_some_and(|a| a.other && !a.multi_select));
        assert_eq!(Kind::Pi.narrowed(&reg(Some("wrapped"))), None, "its role's say");
        assert_eq!(Kind::Pi.narrowed(&reg(Some("headless"))), None);
        let unwrappable = Kind::Pi.narrowed(&reg(Some("unwrappable"))).unwrap();
        assert!(unwrappable.say.is_some() && unwrappable.prompts.unwrap().answer.is_none(), "shown, not answered");
        assert_eq!(Kind::Opencode.narrowed(&reg(None)), None);
        assert!(Kind::Opencode.capabilities().say.is_none());
    }

    #[test]
    fn shim_prompts_become_protocol_prompts() {
        let at = jiff::Timestamp::now();
        let p = to_prompt(
            &json!({"id": "per_1", "kind": "permission", "tool": {"name": "bash", "input": {"command": "rm -rf x"}}}),
            at,
        )
        .unwrap();
        assert_eq!((p.kind, p.tool.unwrap().input["command"].as_str()), (PromptKind::Permission, Some("rm -rf x")));
        let q = to_prompt(
            &json!({"id": "q1", "kind": "question", "questions": [{"header": "H", "question": "Which?", "multiSelect": true,
                "options": [{"n": 1, "label": "A"}, {"n": 2, "label": "B", "description": "b"}]}]}),
            at,
        )
        .unwrap();
        assert_eq!(q.questions[0].options.len(), 2);
        assert!(q.questions[0].multi_select);
        assert!(to_prompt(&json!({"kind": "question"}), at).is_none(), "no id, no prompt");
        // pi's confirm: a permission with its choices, known from the shim, not the screen.
        let c = to_prompt(
            &json!({"id": "ui-1", "kind": "permission", "tool": {"name": "Delete build?", "input": {"description": "rm -rf build"}},
                "options": [{"n": 1, "label": "Yes"}, {"n": 2, "label": "No"}]}),
            at,
        )
        .unwrap();
        assert_eq!((c.options.len(), c.options_from.as_deref()), (2, Some("hook")));
        // pi's input: free text is its one option.
        let i = to_prompt(
            &json!({"id": "ui-2", "kind": "question", "questions": [{"header": "", "question": "Name?",
                "options": [{"n": 1, "label": "Type something"}], "other": 1}]}),
            at,
        )
        .unwrap();
        assert_eq!(i.questions[0].other, Some(1));
        assert!(i.options_from.is_none());
    }

    fn plugin(kind: Kind, home: &Path) -> Plugin {
        let p = Plugin {
            kind,
            settings: OnceLock::new(),
            prompts: Mutex::default(),
            queues: Mutex::default(),
            turns: Mutex::default(),
            codex: Default::default(),
            tracker: Mutex::default(),
            problem: Mutex::default(),
            codex_restart: Mutex::default(),
            codex_local: Mutex::default(),
            codex_tabs: Mutex::default(),
        };
        let _ = p.settings.set(Settings {
            home: home.into(),
            dir: home.join(match kind {
                Kind::Pi => ".pi/agent",
                Kind::Codex => ".codex",
                Kind::Opencode => ".config/opencode",
                Kind::Gemini | Kind::Agy => ".gemini",
                Kind::Cursor => ".cursor",
            }),
            state: files::state_dir(home, kind.name()),
            program: "opencode-not-here".into(),
            install: true,
        });
        p
    }

    #[test]
    fn pi_transcripts_are_found_converted_and_located() {
        let home = tempfile::tempdir().unwrap();
        let p = plugin(Kind::Pi, home.path());
        let dir = home.path().join(".pi/agent/sessions/--w--");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("2026-11-28T09-16-39-558Z_01a2-3f06.jsonl"),
            concat!(
                r#"{"type":"session","version":3,"id":"01a2-3f06","cwd":"/w"}"#, "\n",
                r#"{"type":"message","timestamp":"t","message":{"role":"user","content":[{"type":"text","text":"hello"}]}}"#, "\n"
            ),
        )
        .unwrap();
        let path = p.transcript("01a2-3f06").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains(r#""text":"hello""#) && text.contains(r#""type":"user""#), "{text}");
        assert_eq!(p.locate("01a2-3f06").as_deref(), Some("/w"));
        let list = p.transcripts().unwrap();
        assert_eq!((list.len(), list[0].format.as_str()), (1, "fleetlayer-jsonl"));
        assert!(p.transcript("nope").is_err());
    }

    /// Two sessions starting at once in one plugin, each in a folder of its own: both succeed and both folders stay
    /// trusted. They shared one temporary file, and one start failed ("writing config.toml: No such file or
    /// directory") while its copy of the file could drop the other's folder.
    #[test]
    fn starts_at_the_same_moment_each_keep_their_folder() {
        let home = tempfile::tempdir().unwrap();
        let codex = std::sync::Arc::new(plugin(Kind::Codex, home.path()));
        let dirs: Vec<String> = (0..8)
            .map(|i| {
                let d = home.path().join(format!("w/p{i}"));
                std::fs::create_dir_all(&d).unwrap();
                d.to_str().unwrap().to_string()
            })
            .collect();
        let runs: Vec<_> = dirs
            .iter()
            .cloned()
            .map(|d| {
                let codex = codex.clone();
                std::thread::spawn(move || codex.prepare(&d, false))
            })
            .collect();
        for r in runs {
            assert_eq!(r.join().unwrap(), Ok(true));
        }
        for d in &dirs {
            assert!(codex.trusts(d).unwrap(), "{d} kept");
        }
        assert_eq!(codex.trusted().len(), dirs.len(), "each recorded to take back");
    }

    /// Codex keeps a folder's trust in config.toml beside the person's own settings, which a start never disturbs
    /// (sc-8650).
    #[test]
    fn codex_folders_are_trusted_in_its_config_keeping_everything_else() {
        let home = tempfile::tempdir().unwrap();
        let (project, codex) = (home.path().join("w/app"), plugin(Kind::Codex, home.path()));
        std::fs::create_dir_all(&project).unwrap();
        let project = project.to_str().unwrap();
        let config = home.path().join(".codex/config.toml");
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        let mine = "# my settings\nmodel = \"gpt-6\"\n\n[projects.\"/srv/mine\"]\ntrust_level = \"trusted\"\n\n[tui]\nscreen_reader_detection_done = true";
        std::fs::write(&config, mine).unwrap();
        for broad in ["/", home.path().to_str().unwrap()] {
            assert!(codex.prepare(broad, false).is_err(), "{broad}");
        }
        assert!(!codex.trusts(project).unwrap(), "a check before it");
        assert!(codex.trusts("/srv/mine").unwrap(), "the person's own");
        assert_eq!(std::fs::read_to_string(&config).unwrap(), mine, "a check writes nothing");
        assert!(codex.prepare(project, false).unwrap(), "added by this call");
        assert!(codex.trusts(project).unwrap());
        let text = std::fs::read_to_string(&config).unwrap();
        assert!(text.starts_with(mine), "the person's file is kept as it was:\n{text}");
        let t: toml::Table = text.parse().unwrap();
        assert_eq!(t["projects"][project]["trust_level"].as_str(), Some("trusted"));
        assert!(!codex.prepare(project, false).unwrap(), "already there: not this call's");
        // Codex writes its own settings after it; a failed start takes back only the folder's table.
        std::fs::write(&config, format!("{text}\n[notice]\nhide = true\n")).unwrap();
        codex.prepare(project, true).unwrap();
        let after = std::fs::read_to_string(&config).unwrap();
        assert_eq!(after, format!("{mine}\n\n[notice]\nhide = true\n"));
        // The person's own answer stays theirs, an untrusted one too, and is never taken back.
        let untrusted = format!("{after}\n[projects.\"{project}\"]\ntrust_level = \"untrusted\"\n");
        std::fs::write(&config, &untrusted).unwrap();
        assert!(!codex.prepare(project, false).unwrap());
        codex.prepare(project, true).unwrap();
        assert_eq!(std::fs::read_to_string(&config).unwrap(), untrusted);
        // `install: false` takes back what it added; a file it created and left empty goes.
        std::fs::remove_file(&config).unwrap();
        assert!(codex.prepare(project, false).unwrap());
        assert!(std::fs::read_to_string(&config).unwrap().starts_with("[projects."));
        codex.untrust(None).unwrap();
        assert!(!config.exists());
        // A table the person extended since isn't taken back.
        assert!(codex.prepare(project, false).unwrap());
        let extended = format!("{}sandbox = \"read-only\"\n", std::fs::read_to_string(&config).unwrap());
        std::fs::write(&config, &extended).unwrap();
        codex.prepare(project, true).unwrap();
        assert_eq!(std::fs::read_to_string(&config).unwrap(), extended);
    }

    #[test]
    fn folders_are_trusted_where_each_harness_asks() {
        let home = tempfile::tempdir().unwrap();
        let (project, gem) = (home.path().join("w/app"), plugin(Kind::Gemini, home.path()));
        std::fs::create_dir_all(&project).unwrap();
        let project = project.to_str().unwrap();
        // Never a folder whose trust would cover the home folder or everything.
        for broad in ["/", home.path().to_str().unwrap(), home.path().parent().unwrap().to_str().unwrap()] {
            assert!(gem.prepare(broad, false).is_err(), "{broad}");
            assert!(plugin(Kind::Pi, home.path()).prepare(broad, false).is_err(), "{broad}");
        }
        assert!(!gem.trusts(project).unwrap());
        gem.prepare(project, false).unwrap();
        assert!(gem.trusts(project).unwrap());
        let v: Value =
            serde_json::from_slice(&std::fs::read(home.path().join(".gemini/trustedFolders.json")).unwrap()).unwrap();
        assert_eq!(v[project], "TRUST_FOLDER");
        // A failed start takes it back; a folder the person trusted is never taken back.
        gem.prepare(project, true).unwrap();
        assert!(!home.path().join(".gemini/trustedFolders.json").exists(), "a file left empty is removed");
        std::fs::write(home.path().join(".gemini/trustedFolders.json"), format!(r#"{{"{project}":"TRUST_FOLDER"}}"#))
            .unwrap();
        gem.prepare(project, false).unwrap();
        gem.prepare(project, true).unwrap();
        let v: Value =
            serde_json::from_slice(&std::fs::read(home.path().join(".gemini/trustedFolders.json")).unwrap()).unwrap();
        assert_eq!(v[project], "TRUST_FOLDER", "the person's own entry stays");
        let other = home.path().join("w/other");
        std::fs::create_dir_all(&other).unwrap();
        let other = other.to_str().unwrap();
        assert!(plugin(Kind::Gemini, home.path()).prepare(other, false).unwrap(), "added by this call");
        let v: Value =
            serde_json::from_slice(&std::fs::read(home.path().join(".gemini/trustedFolders.json")).unwrap()).unwrap();
        assert_eq!(v[other], "TRUST_FOLDER");
        assert!(!plugin(Kind::Gemini, home.path()).prepare(other, false).unwrap(), "already there: not this call's");
        plugin(Kind::Pi, home.path()).prepare(other, false).unwrap();
        let v: Value =
            serde_json::from_slice(&std::fs::read(home.path().join(".pi/agent/trust.json")).unwrap()).unwrap();
        assert_eq!(v[other], true);
        let cursor = plugin(Kind::Cursor, home.path());
        cursor.prepare(other, false).unwrap();
        let marker = home.path().join(".cursor/projects").join(cursor_slug(other)).join(".workspace-trusted");
        assert!(marker.is_file());
        cursor.untrust(None).unwrap();
        assert!(!marker.exists(), "install: false takes it out");
    }

    #[test]
    fn folders_other_users_can_write_to_are_never_trusted() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        for (name, mode) in [("shared", 0o777), ("sticky", 0o1755), ("tmp-like", 0o1777)] {
            let d = home.path().join(name);
            std::fs::create_dir(&d).unwrap();
            std::fs::set_permissions(&d, std::fs::Permissions::from_mode(mode)).unwrap();
            for kind in [Kind::Pi, Kind::Gemini, Kind::Cursor] {
                let e = plugin(kind, home.path()).prepare(d.to_str().unwrap(), false).unwrap_err();
                assert!(e.contains("other users can write"), "{name} {kind:?}: {e}");
            }
        }
        // `/tmp` itself, whatever the machine.
        if std::fs::metadata("/tmp").is_ok_and(|m| m.permissions().mode() & 0o1000 != 0) {
            assert!(plugin(Kind::Pi, home.path()).prepare("/tmp", false).is_err());
        }
    }

    #[test]
    fn the_shim_goes_in_only_where_the_harness_is_set_up() {
        let home = tempfile::tempdir().unwrap();
        let p = plugin(Kind::Opencode, home.path());
        assert!(!p.install(None).unwrap(), "no ~/.config/opencode: nothing to do");
        std::fs::create_dir_all(home.path().join(".config/opencode")).unwrap();
        assert!(p.install(None).unwrap());
        assert_eq!(
            std::fs::read_to_string(home.path().join(".config/opencode/plugins/fleetlayer.js")).unwrap(),
            OPENCODE_SHIM
        );
        assert!(!p.install(None).unwrap(), "already there");
    }
}
