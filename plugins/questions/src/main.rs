//! fleetlayer-questions: questions an agent asks its person without stopping (`fleetlayer ask`, sc-10149). The agent
//! asks and carries on; the question shows on its session in every app (`meta.forms`), the person answers from
//! whichever device they have, and the answer comes back to the session as a message (`docs/plugins/questions.md`).
//!
//! Run with no arguments, it's the node plugin, on every node whose agents may ask: it keeps this node's questions in
//! one file, puts each session's open ones on it (`_fleetlayer.dev/session/forms`), takes the first answer to each
//! (`_fleetlayer.dev/form/answer`) and sends it to the session with the question's own delivery ID. Agents reach it
//! through the `questions` tool the same node shares, `fleetlayer-questions serve --caller {caller}`.
//!
//! A question outlives its session: it stays on the session, shown as ended, until it's answered, withdrawn by its
//! asker or dismissed by a person. An answer to a session that has ended resumes it (`_fleetlayer.dev/session/start`
//! with `resume`), the answer its first prompt; one that can't be resumed is kept, and the person told why.
//!
//! It has no settings: its state is `~/.local/state/fleetlayer/questions`. Grants: `session.forms`, `sessions.query`,
//! `message.send`, `event.publish`, `session.start`.

mod store;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use clap::{Parser, Subcommand};
use fleetlayer_plugin::{Handler, Peer, answer, params};
use fleetlayer_protocol::acp::{self, Capabilities, Implementation, InitializeRequest, InitializeResponse};
use fleetlayer_protocol::ext::{self, Event, MessageSend, NodeMeta, PluginMeta, Roles, meta_key};
use fleetlayer_protocol::forms::{FormAnswer, SessionForms};
use fleetlayer_protocol::rpc::{RpcError, code};
use jiff::Timestamp;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{Mutex, OnceCell};

use crate::store::{Ask, Store};

#[derive(Parser, Debug)]
#[command(name = "fleetlayer-questions", version = fleetlayer_protocol::build::VERSION_LINE, about = "Questions an agent asks its person without stopping")]
struct Args {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// The MCP server the node shares as the `questions` tool: `args: [serve, --caller, "{caller}"]`.
    Serve {
        /// `<tab>@<node>` of the caller, as the control plane recorded it.
        #[arg(long, allow_hyphen_values = true)]
        caller: String,
    },
}

/// No settings yet: its state is always `~/.local/state/fleetlayer/questions` (or `--state-dir`), where the tool's
/// server finds its socket too.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {}

const NODE_TIMEOUT: Duration = Duration::from_secs(20);
/// After a start, the pauses (in seconds) before showing again the questions the node couldn't take yet; then every
/// minute.
const QUICK_RETRY: [u64; 4] = [2, 4, 8, 16];
/// How long a resume through the control plane may take: a session start waits for the agent to take input.
const RESUME_TIMEOUT: Duration = Duration::from_secs(150);
/// How long the person's device waits to hear what became of an answer to an ended session (its resume) before it's
/// told the answer was taken and the resume goes on without it: inside the node's 20 seconds for a form's answer.
const ANSWER_WAIT: Duration = Duration::from_secs(12);
pub const TOOLS: &[&str] = &["ask", "status", "cancel"];

/// Whether the node said the message may have arrived (a timeout on the way, a resend of one being handed over).
fn may_have_arrived(e: &RpcError) -> bool {
    e.data.as_ref().is_some_and(|d| d["mayHaveArrived"] == true)
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

fn state_dir(home: &Path) -> PathBuf {
    home.join(".local/state/fleetlayer/questions")
}

/// The plugin: the questions, and the node it runs under once it said hello.
pub struct Plugin {
    store: Mutex<Option<Store>>,
    peer: OnceCell<Peer>,
    node: OnceCell<String>,
    /// Why the last send of an answer failed, while one is still to send.
    stuck: Mutex<Option<String>>,
    /// Sessions with open questions the node said it doesn't have yet (it's starting, and its session managers haven't
    /// listed theirs): shown again every minute. Their questions stay open, whatever happens.
    unshown: Mutex<std::collections::BTreeSet<String>>,
    /// Questions whose answer is being sent now, so two sends (the answer's own, the minute's) never resume twice.
    sending: Mutex<std::collections::BTreeSet<String>>,
    /// Who last typed into each question's answer and when, by (session ID, question ID), from the cards (sc-12196):
    /// withdrawing or replacing one within [`TYPING_HOLD`] is refused unless forced. Kept in memory only.
    typing: std::sync::Mutex<std::collections::HashMap<(String, String), (String, std::time::Instant)>>,
}

/// How long after someone last typed into a question's answer withdrawing or replacing it waits for `--force`. The
/// cards say they're typing every 20 seconds or so while someone types.
pub const TYPING_HOLD: Duration = Duration::from_secs(120);

/// What became of an answer's send.
#[derive(Debug, PartialEq)]
pub enum Sent {
    /// Handed to the session (or held for it, or it may have arrived).
    Delivered,
    /// Its session had ended and was resumed with it, in tab `tab`.
    Resumed { tab: String },
    /// Its session had ended and couldn't be resumed: kept.
    Kept { why: String },
    /// Not sent: tried again in a minute, or already being sent.
    Later,
}

impl Sent {
    /// What the person who answered is told, beside "taken".
    pub fn note(&self) -> Option<String> {
        match self {
            Sent::Resumed { tab } => Some(format!(
                "Its session had ended: answering resumed it ({tab}), with your answer as its first message."
            )),
            Sent::Kept { why } => Some(format!(
                "Its session has ended and couldn't be resumed ({why}). Your answer is kept: the agent gets it if its \
                 session comes back."
            )),
            Sent::Delivered | Sent::Later => None,
        }
    }
}

impl Plugin {
    fn new() -> Plugin {
        Plugin {
            store: Mutex::new(None),
            peer: OnceCell::new(),
            node: OnceCell::new(),
            stuck: Mutex::new(None),
            unshown: Mutex::new(Default::default()),
            sending: Mutex::new(Default::default()),
            typing: Default::default(),
        }
    }

    fn peer(&self) -> Result<&Peer, String> {
        self.peer.get().ok_or_else(|| "the questions plugin hasn't started yet".to_string())
    }

    /// The session `caller` names (`<tab or ID>@<node>`), which must be on this node.
    async fn session_of(&self, caller: &str) -> Result<String, String> {
        let node = self.node.get().map(String::as_str).unwrap_or_default();
        let Some((name, _)) = caller.rsplit_once('@').filter(|(n, at)| !n.is_empty() && *n != "-" && *at == node)
        else {
            return Err(format!("only a session on {node} asks its questions here (the caller is {caller})"));
        };
        let v: Value = self
            .peer()?
            .request_within(ext::method::SESSIONS_QUERY, &json!({}), NODE_TIMEOUT)
            .await
            .map_err(|e| e.message)?;
        let escaped = |id: &str| format!("session-{}", id.replace(':', "-"));
        v["sessions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|s| s["ended"].is_null())
            .find_map(|s| {
                let id = s["sessionId"].as_str()?;
                (id == name || s["meta"]["tab"].as_str() == Some(name) || escaped(id) == name).then(|| id.to_string())
            })
            .ok_or_else(|| format!("no session {name} on {node}"))
    }

    /// Whether the node runs session `session_id` now (an answer to one that ended resumes it).
    async fn running(&self, session_id: &str) -> bool {
        let Ok(peer) = self.peer() else { return false };
        let Ok(v) = peer.request_within::<_, Value>(ext::method::SESSIONS_QUERY, &json!({}), NODE_TIMEOUT).await else {
            return false;
        };
        v["sessions"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|s| s["sessionId"] == session_id && s["ended"].is_null() && s["meta"]["running"] != json!(false))
    }

    /// Put the session's open questions on it, with its tab, so a node that no longer lists it (it ended before the
    /// node restarted) lists it again, ended, to show them.
    async fn show(&self, session_id: &str) {
        let (forms, tab) = match self.store.lock().await.as_ref() {
            Some(s) => (s.open_of(session_id), s.tab_of(session_id)),
            None => return,
        };
        let Ok(peer) = self.peer() else { return };
        let p = SessionForms { session_id: session_id.into(), forms, tab };
        match peer.request_within::<_, Value>(ext::method::SESSION_FORMS, &p, NODE_TIMEOUT).await {
            Ok(_) => {
                self.unshown.lock().await.remove(session_id);
            }
            // The node refuses forms for a session it doesn't have until its session managers have listed theirs
            // (right after it starts): shown again every minute. A question never ends because of this (7 Dec 2026, a
            // deploy withdrew q_13 and q_14).
            Err(e) if e.code == code::REFUSED && e.message.starts_with("no session") => {
                self.unshown.lock().await.insert(session_id.to_string());
            }
            Err(e) => {
                tracing::warn!("couldn't show {session_id}'s questions: {}", e.message);
                // A node that didn't answer in time is asked again; forms it calls invalid stay as they are.
                if e.code != code::INVALID_PARAMS {
                    self.unshown.lock().await.insert(session_id.to_string());
                }
            }
        }
    }

    /// Send the answer to `id` (or the news it was dismissed) to its session, once: its delivery ID is the
    /// question's. Delivered, held for a paused session, or "it may have arrived" all count as sent (at most once;
    /// `status` still shows the answer). A session that has ended is resumed with the answer as its first prompt
    /// ([`Plugin::resume_with`]); a dismissal isn't worth a resume. Anything else is tried again and reported.
    async fn deliver(&self, id: &str) -> Sent {
        if !self.sending.lock().await.insert(id.to_string()) {
            return Sent::Later;
        }
        let sent = self.deliver_once(id).await;
        self.sending.lock().await.remove(id);
        sent
    }

    async fn deliver_once(&self, id: &str) -> Sent {
        let (to, text, delivery_id, dismissed, resume_tried, cut_short) = {
            let mut store = self.store.lock().await;
            let Some(s) = store.as_mut() else { return Sent::Later };
            let Some(q) = s.get(id) else { return Sent::Later };
            // `sending` still set: a send before a restart never had its outcome, and may have arrived.
            let (dismissed, resume_tried, cut_short) = match &q.state {
                store::State::Answered { sent: false, resume, sending, .. } => (false, resume.is_some(), *sending),
                store::State::Dismissed { sent: false, .. } => (true, false, false),
                _ => return Sent::Later,
            };
            let picked = (q.session_id.clone(), store::answer_message(q), s.delivery_id(id));
            if !s.sending(id, true) {
                return Sent::Later;
            }
            (picked.0, picked.1, picked.2, dismissed, resume_tried, cut_short)
        };
        let sent = self.send_or_resume(id, &to, text, delivery_id, dismissed, resume_tried, cut_short).await;
        if let Some(s) = self.store.lock().await.as_mut() {
            s.sending(id, false);
        }
        sent
    }

    async fn send_or_resume(
        &self,
        id: &str,
        to: &str,
        text: String,
        delivery_id: String,
        dismissed: bool,
        resume_tried: bool,
        cut_short: bool,
    ) -> Sent {
        let to = to.to_string();
        let Ok(peer) = self.peer() else { return Sent::Later };
        let m = MessageSend {
            to: to.clone(),
            text: text.clone(),
            untrusted: false,
            subkind: Some("answer".into()),
            refuse_if_blocked: false,
            repeat_key: None,
            delivery_id: Some(delivery_id),
        };
        let started = std::time::Instant::now();
        let r = peer.request_within::<_, Value>(ext::method::MESSAGE_SEND, &m, NODE_TIMEOUT).await;
        let ms = started.elapsed().as_millis() as u64;
        let gone = |e: &RpcError| [code::NO_SUCH, code::UNKNOWN_SESSION, code::NOT_HERE].contains(&e.code);
        match r {
            Err(e) if !(e.code == code::HELD || may_have_arrived(&e) || gone(&e)) => {
                tracing::warn!("couldn't send the answer to {id} yet: {}", e.message);
                *self.stuck.lock().await = Some(format!("the answer to {id} couldn't be sent yet: {}", e.message));
                return Sent::Later;
            }
            Err(e) if gone(&e) && dismissed => {
                tracing::info!("{to} has ended: it isn't resumed to hear {id} was dismissed ({})", e.message);
            }
            // Kept already: it waits for its session to come back, and isn't resumed again.
            Err(_) if resume_tried => return Sent::Later,
            // A send before a restart may have handed it over before the session ended: never twice.
            Err(e) if gone(&e) && cut_short => {
                tracing::info!(
                    "{to} has ended, and the answer to {id} may have reached it before a restart: not resumed"
                );
            }
            Err(e) if gone(&e) => {
                tracing::info!("{to} has ended: resuming it with the answer to {id} ({})", e.message);
                return self.resume_with(id, &to, text).await;
            }
            Err(e) => tracing::info!(ms, "handed the answer to {id} to the node for {to}: {}", e.message),
            Ok(_) => tracing::info!(ms, "sent the answer to {id} to {to}"),
        }
        if let Some(s) = self.store.lock().await.as_mut() {
            s.sent(id);
        }
        Sent::Delivered
    }

    /// Resume session `session_id`, which has ended, with the answer to `id` as its first prompt: through the node and
    /// the control plane, as `plugin:questions@<node>`, under the session's own tab (decided as a start of that
    /// session, and its first prompt as a message into it: no `close` or `read` of it), framed as the plugin's message,
    /// as a delivered answer is. A resume that may have started counts as sent (at most once); one refused is kept,
    /// with why. Not linked to the control plane now: tried again later.
    async fn resume_with(&self, id: &str, session_id: &str, text: String) -> Sent {
        let Ok(peer) = self.peer() else { return Sent::Later };
        let tab = self.store.lock().await.as_ref().and_then(|s| s.tab_of(session_id));
        let mut p = json!({"resume": session_id, "prompt": text, "notify": "off",
            "why": format!("a person answered its question {id} after it ended")});
        if let Some(t) = &tab {
            p["tab"] = json!(t);
        }
        let r = peer.request_within::<_, Value>(ext::method::SESSION_START, &p, RESUME_TIMEOUT).await;
        let now = Timestamp::now();
        let definite = |e: &RpcError| {
            [code::REFUSED, code::NO_SUCH, code::UNKNOWN_SESSION, code::INVALID_PARAMS].contains(&e.code)
                && !may_have_arrived(e)
        };
        let sent = match r {
            Ok(v) => {
                let tab = v["tab"].as_str().map(str::to_string).or(tab).unwrap_or_else(|| session_id.to_string());
                tracing::info!(%tab, "resumed {session_id} with the answer to {id}");
                Sent::Resumed { tab }
            }
            Err(e) if e.code == code::NOT_HERE => {
                tracing::warn!("couldn't resume {session_id} for {id} yet: {}", e.message);
                *self.stuck.lock().await = Some(format!("the answer to {id} couldn't be sent yet: {}", e.message));
                return Sent::Later;
            }
            Err(e) if definite(&e) => {
                tracing::warn!("couldn't resume {session_id} for {id}: {}", e.message);
                if let Some(s) = self.store.lock().await.as_mut() {
                    s.resumed(id, now, Some(e.message.clone()));
                }
                return Sent::Kept { why: e.message };
            }
            // Timed out, or failed after it may have started: never asked twice.
            Err(e) => {
                tracing::warn!("{session_id}'s resume for {id} may have started: {}", e.message);
                Sent::Resumed { tab: tab.unwrap_or_else(|| session_id.to_string()) }
            }
        };
        if let Some(s) = self.store.lock().await.as_mut() {
            s.resumed(id, now, None);
        }
        sent
    }

    /// Whether it does its job: an answer it took and couldn't hand over is a problem until it's sent.
    async fn report(&self) {
        let (unsent, waiting) = match self.store.lock().await.as_ref() {
            Some(s) => (s.unsent(), s.waiting_for_session()),
            None => Default::default(),
        };
        // An answer kept for a session that couldn't be resumed waits on that session, not on this plugin.
        let unsent: Vec<String> = unsent.into_iter().filter(|id| !waiting.contains(id)).collect();
        let mut stuck = self.stuck.lock().await;
        if unsent.is_empty() {
            *stuck = None;
        }
        if let Ok(peer) = self.peer() {
            let report = ext::PluginStatusReport { problem: stuck.clone(), detail: json!({"unsent": unsent}) };
            peer.notify(ext::method::PLUGIN_STATUS, &report);
        }
    }

    /// Tell the person's devices a question is waiting: who asks and how many questions, never their words.
    fn announce(&self, asker: &str, q: &store::Question) {
        let Ok(peer) = self.peer() else { return };
        let n = q.form.questions.len();
        let who = q.form.to.as_deref().map(|t| format!(" {t}")).unwrap_or_default();
        let e = Event {
            channel: "questions".into(),
            kind: "person.asked".into(),
            subject: Some(asker.into()),
            at: Timestamp::now(),
            dedupe_key: Some(format!("{}:{}:{}", q.session_id, q.form.id, q.form.version)),
            summary: format!("{asker} asks{who} {n} question{}", if n == 1 { "" } else { "s" }),
            body: json!({"session": asker, "sessionId": q.session_id, "formId": q.form.id,
                "version": q.form.version, "to": q.form.to, "priority": q.form.priority, "questions": n}),
        };
        let peer = peer.clone();
        tokio::spawn(async move {
            if let Err(e) = peer.request_within::<_, Value>(ext::method::EVENT_PUBLISH, &e, NODE_TIMEOUT).await {
                tracing::warn!("couldn't announce a question: {}", e.message);
            }
        });
    }

    /// Someone is typing an answer to `form_id` on `session_id`.
    pub fn typed(&self, session_id: &str, form_id: &str, person: &str) {
        let mut t = self.typing.lock().unwrap_or_else(|e| e.into_inner());
        t.retain(|_, (_, at)| at.elapsed() < TYPING_HOLD);
        t.insert((session_id.into(), form_id.into()), (person.into(), std::time::Instant::now()));
    }

    /// Why `form_id` can't be withdrawn (or, with `replace`, replaced) right now: someone typed into its answer within
    /// [`TYPING_HOLD`]. `cli` says `--force` for the command line; any other caller (the MCP tools) reads `force: true`.
    pub fn typing_refusal(&self, session_id: &str, form_id: &str, replace: bool, cli: bool) -> Option<String> {
        let t = self.typing.lock().unwrap_or_else(|e| e.into_inner());
        let (person, at) = t.get(&(session_id.to_string(), form_id.to_string()))?;
        let verb = if replace { "replace" } else { "withdraw" };
        let force = if cli { "--force" } else { "force: true" };
        (at.elapsed() < TYPING_HOLD).then(|| {
            format!(
                "{person} is typing an answer to {form_id} right now. Wait for it (it's on its way), or {verb} it anyway \
                 with {force}: they keep what they typed and can send it to you as a message."
            )
        })
    }

    /// One request on the socket, from the tool's server for `caller`.
    pub async fn op(self: &Arc<Self>, op: &str, caller: &str, args: Value) -> Result<Value, String> {
        let session_id = self.session_of(caller).await?;
        let now = Timestamp::now();
        match op {
            "ask" => {
                let mut args = args;
                let mut flag =
                    |k: &str| args.as_object_mut().and_then(|o| o.remove(k)).and_then(|f| f.as_bool()) == Some(true);
                let (force, cli) = (flag("force"), flag("cli"));
                if let Some(old) = args["replaces"].as_str().filter(|_| !force)
                    && let Some(why) = self.typing_refusal(&session_id, old, true, cli)
                {
                    return Err(why);
                }
                let args = fleetlayer_protocol::forms::ask_input(args)?;
                let a: Ask = serde_json::from_value(args).map_err(|e| format!("the question: {e}"))?;
                let q = {
                    let mut store = self.store.lock().await;
                    store.as_mut().ok_or("not started")?.ask(caller, &session_id, a, now)?
                };
                self.show(&session_id).await;
                self.announce(caller, &q);
                Ok(json!({"id": q.form.id, "version": q.form.version, "state": "open",
                    "note": "Carry on: the answer comes to this session as a message."}))
            }
            "cancel" => {
                let id = args["id"].as_str().ok_or("which question? (id)")?;
                if args["force"] != true
                    && let Some(why) = self.typing_refusal(&session_id, id, false, args["cli"] == true)
                {
                    return Err(why);
                }
                self.store.lock().await.as_mut().ok_or("not started")?.cancel(&session_id, id, now)?;
                self.show(&session_id).await;
                Ok(json!({"id": id, "state": "withdrawn"}))
            }
            "status" => {
                let mut store = self.store.lock().await;
                let mut v = store.as_mut().ok_or("not started")?.status(&session_id, now);
                if let Some(id) = args["id"].as_str() {
                    v = v["questions"]
                        .as_array()
                        .and_then(|l| l.iter().find(|q| q["id"] == id).cloned())
                        .ok_or_else(|| format!("this session has no question {id}"))?;
                }
                Ok(v)
            }
            other => Err(format!("no operation {other}")),
        }
    }

    /// After a start: show every session's open questions again; then, every minute, send answers taken but not
    /// sent (the session was paused, the node busy) and say how it's doing.
    async fn resume(self: Arc<Self>) {
        let sessions = self.store.lock().await.as_ref().map(Store::sessions).unwrap_or_default();
        for s in sessions {
            self.show(&s).await;
        }
        // Right after the node starts its session managers haven't listed yet: try again soon, so the questions are
        // back within seconds of a deploy rather than a minute.
        for secs in QUICK_RETRY {
            if self.unshown.lock().await.is_empty() || self.peer().map_or(true, Peer::is_closed) {
                break;
            }
            tokio::time::sleep(Duration::from_secs(secs)).await;
            let unshown: Vec<String> = self.unshown.lock().await.iter().cloned().collect();
            for s in unshown {
                self.show(&s).await;
            }
        }
        loop {
            let unshown: Vec<String> = self.unshown.lock().await.iter().cloned().collect();
            for s in unshown {
                self.show(&s).await;
            }
            let unsent = self.store.lock().await.as_ref().map(Store::unsent).unwrap_or_default();
            for id in unsent {
                self.deliver(&id).await;
            }
            self.report().await;
            if self.peer().map_or(true, Peer::is_closed) {
                return;
            }
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    }
}

struct Shared(Arc<Plugin>);

#[async_trait]
impl Handler for Shared {
    async fn request(&self, peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
        match method {
            acp::method::INITIALIZE => {
                let req: InitializeRequest = params(p)?;
                let node: NodeMeta = ext::get_meta(req.client_capabilities.meta.as_ref(), meta_key::NODE)
                    .map_err(RpcError::invalid_params)?
                    .ok_or_else(|| RpcError::refused("fleetlayer-questions runs under a Fleetlayer node"))?;
                if !node.config.is_null() {
                    serde_json::from_value::<Config>(node.config.clone()).map_err(RpcError::invalid_params)?;
                }
                let dir = state_dir(Path::new(&node.home));
                let mut store = self.0.store.lock().await;
                if store.is_none() {
                    let opened = Store::open(dir.clone()).map_err(RpcError::internal)?;
                    let listener = bind(&dir.join("questions.sock")).map_err(RpcError::internal)?;
                    *store = Some(opened);
                    let _ = self.0.peer.set(peer.clone());
                    let _ = self.0.node.set(node.node.clone());
                    tokio::spawn(listen(self.0.clone(), listener));
                    let plugin = self.0.clone();
                    tokio::spawn(async move {
                        // Once the node has had our answer.
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        plugin.resume().await;
                    });
                }
                answer(&InitializeResponse {
                    protocol_version: fleetlayer_protocol::ACP_PROTOCOL,
                    agent_capabilities: Capabilities {
                        meta: Some(ext::meta_with(meta_key::PLUGIN, &PluginMeta::new(Roles::default()))),
                        ..Default::default()
                    },
                    agent_info: Some(Implementation {
                        name: "fleetlayer-questions".into(),
                        title: Some("Questions".into()),
                        version: env!("CARGO_PKG_VERSION").into(),
                    }),
                    auth_methods: vec![],
                })
            }
            ext::method::FORM_ANSWER => {
                let a: FormAnswer = params(p)?;
                let answered = match self.0.store.lock().await.as_mut() {
                    Some(s) => s.answer(&a),
                    None => return Err(RpcError::refused("the questions plugin hasn't started yet")),
                };
                let mut answered = answered;
                if answered.taken {
                    let ended = !a.dismiss && !self.0.running(&a.session_id).await;
                    let plugin = self.0.clone();
                    let sending = tokio::spawn(async move {
                        plugin.show(&a.session_id).await;
                        plugin.deliver(&a.form_id).await
                    });
                    // The person hears whether a session that had ended was resumed with their answer, when that's
                    // known in time; the send goes on either way.
                    if ended && let Ok(Ok(sent)) = tokio::time::timeout(ANSWER_WAIT, sending).await {
                        answered.note = sent.note();
                    }
                }
                answer(&answered)
            }
            ext::method::PING => Ok(json!({})),
            _ => Err(RpcError::method_not_found(method)),
        }
    }

    async fn notification(&self, _peer: &Peer, method: &str, p: Value) {
        if method == ext::method::FORM_TYPING
            && let Ok(t) = serde_json::from_value::<fleetlayer_protocol::forms::FormTyping>(p)
        {
            self.0.typed(&t.session, &t.form_id, &t.person);
        }
    }
}

/// The socket the tool's server uses: only this Unix user may connect.
fn bind(path: &Path) -> anyhow::Result<tokio::net::UnixListener> {
    use std::os::unix::fs::PermissionsExt;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    if std::os::unix::net::UnixStream::connect(path).is_ok() {
        anyhow::bail!("{} is in use: is another fleetlayer-questions running here?", path.display());
    }
    let _ = std::fs::remove_file(path);
    let listener = tokio::net::UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

async fn listen(plugin: Arc<Plugin>, listener: tokio::net::UnixListener) {
    while let Ok((stream, _)) = listener.accept().await {
        let plugin = plugin.clone();
        tokio::spawn(async move {
            let (r, mut w) = stream.into_split();
            let Ok(Some(line)) = BufReader::new(r).lines().next_line().await else { return };
            let req: Value = serde_json::from_str(&line).unwrap_or_default();
            let out = match req["caller"].as_str() {
                Some(caller) => plugin.op(req["op"].as_str().unwrap_or(""), caller, req["args"].clone()).await,
                None => Err("a question comes from a session, through the questions tool".to_string()),
            };
            let reply = match out {
                Ok(v) => json!({"result": v}),
                Err(e) => json!({"error": e}),
            };
            let _ = w.write_all((reply.to_string() + "\n").as_bytes()).await;
        });
    }
}

fn tools() -> Value {
    json!({"tools": [
        {
            "name": "ask",
            "description": "Ask your person something without stopping: the question shows on this session in their \
                apps, and the answer comes back to this session as a message. Carry on with what doesn't depend on it.",
            "inputSchema": {"type": "object", "properties": {
                "questions": {"type": "array", "minItems": 1, "maxItems": 4, "items": {"type": "object", "properties": {
                    "question": {"type": "string"},
                    "header": {"type": "string", "description": "A short label, up to 24 characters."},
                    "kind": {"type": "string", "enum": ["one", "many", "yesNo", "text", "done"], "description": "done: a step for the person to do, answered with one Done (no options needed), their own words, or both. Every question takes their own words."},
                    "options": {"type": "array", "maxItems": 8, "items": {"type": "object", "properties": {
                        "label": {"type": "string"}, "description": {"type": "string"},
                        "recommended": {"type": "boolean", "description": "true on the one option you recommend."},
                        "preview": {"type": "string", "description": "Text shown beside the option (monospace)."}
                    }, "required": ["label"]}}
                }, "required": ["question", "kind"]}},
                "title": {"type": "string"},
                "topic": {"type": "string"},
                "priority": {"type": "string", "enum": ["low", "normal", "high"]},
                "to": {"type": "string", "description": "The handle of the one person who may answer."},
                "replaces": {"type": "string", "description": "The id of an open question of yours this one replaces."},
                "force": {"type": "boolean", "description": "Replace it even while someone is typing an answer to it."},
                "where": {"type": "string", "description": "Where they can do it: anywhere, desk (their computer, not the phone) or machine:<node>. Left out, it's read from needs and the words (Touch ID or the Mac's browser mean desk; 1Password and passkeys work on the phone too)."},
                "page": {"type": "string", "description": "A page for them to look at, <space>/<folder>: ask a done step (\"Review the onboarding screens\"), ticked once they've looked."},
                "needs": {"type": "array", "items": {"type": "string", "enum": ["touch-id", "1password", "passkey", "browser"]}, "description": "What doing it takes. Left out, it's read from the words."}
            }, "required": ["questions"]}
        },
        {
            "name": "status",
            "description": "This session's questions (or one, by id): open, answered (with the answer) or withdrawn.",
            "inputSchema": {"type": "object", "properties": {"id": {"type": "string"}}}
        },
        {"name": "cancel", "description": "Withdraw an open question of this session's (refused for a moment while \
            someone is typing an answer to it, unless force).", "inputSchema": {"type": "object", "properties": {
            "id": {"type": "string"}, "force": {"type": "boolean"}}, "required": ["id"]}}
    ]})
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let dir = state_dir(&home());
    match args.command {
        None => {
            tracing_subscriber::fmt()
                .with_writer(std::io::stderr)
                .with_ansi(false)
                .with_env_filter(
                    tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
                )
                .init();
            fleetlayer_plugin::serve_stdio(Arc::new(Shared(Arc::new(Plugin::new())))).await;
        }
        Some(Command::Serve { caller }) => {
            let socket = dir.join("questions.sock");
            fleetlayer_plugin::relay::serve_mcp("fleetlayer-questions", tools(), |name, args| {
                let (socket, caller) = (socket.clone(), caller.clone());
                async move {
                    if !TOOLS.contains(&name.as_str()) {
                        return Err(format!("no tool called {name}"));
                    }
                    fleetlayer_plugin::relay::ask(&socket, "the questions plugin", &name, Some(&caller), args).await
                }
            })
            .await;
        }
    }
    Ok(())
}
