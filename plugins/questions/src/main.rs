//! fleetlayer-questions: questions an agent asks its person without stopping (`fleetlayer ask`, sc-10149). The agent
//! asks and carries on; the question shows on its session in every app (`meta.forms`), the person answers from
//! whichever device they have, and the answer comes back to the session as a message (`docs/plugins/questions.md`).
//!
//! Run with no arguments, it's the node plugin, on every node whose agents may ask: it keeps this node's questions in
//! one file, puts each session's open ones on it (`_fleetlayer.dev/session/forms`), takes the first answer to each
//! (`_fleetlayer.dev/form/answer`) and sends it to the session with the question's own delivery ID. Agents reach it
//! through the `questions` tool the same node shares, `fleetlayer-questions serve --caller {caller}`.
//!
//! It has no settings: its state is `~/.local/state/fleetlayer/questions`. Grants: `session.forms`, `sessions.query`, `message.send`, `event.publish`.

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
    /// Sessions the node said it doesn't have, while their questions wait to see whether it was only starting up.
    missing: Mutex<store::Missing>,
}

impl Plugin {
    fn new() -> Plugin {
        Plugin {
            store: Mutex::new(None),
            peer: OnceCell::new(),
            node: OnceCell::new(),
            stuck: Mutex::new(None),
            missing: Mutex::new(store::Missing::default()),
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

    /// Put the session's open questions on it.
    async fn show(&self, session_id: &str) {
        let forms = match self.store.lock().await.as_ref() {
            Some(s) => s.open_of(session_id),
            None => return,
        };
        let Ok(peer) = self.peer() else { return };
        let p = SessionForms { session_id: session_id.into(), forms };
        match peer.request_within::<_, Value>(ext::method::SESSION_FORMS, &p, NODE_TIMEOUT).await {
            Ok(_) => self.missing.lock().await.found(session_id),
            // The node refuses forms for a session it doesn't have. Right after it starts it has listed none yet, so
            // its questions end only once it has gone on not having it (`MISSING_GRACE_SECS`), asked every minute.
            Err(e) if e.code == code::REFUSED && e.message.starts_with("no session") => {
                if self.missing.lock().await.gone(session_id, Timestamp::now())
                    && let Some(s) = self.store.lock().await.as_mut()
                {
                    s.retire(session_id, Timestamp::now());
                }
            }
            Err(e) => tracing::warn!("couldn't show {session_id}'s questions: {}", e.message),
        }
    }

    /// Send the answer to `id` to its session, once: its delivery ID is the question's. Delivered, held for a paused
    /// session, or "it may have arrived" all count as sent (at most once; `status` still shows the answer); a session
    /// that ended gets nothing more; anything else is tried again and reported.
    async fn deliver(&self, id: &str) {
        let (to, text, delivery_id) = {
            let store = self.store.lock().await;
            let Some(s) = store.as_ref() else { return };
            let Some(q) = s.get(id) else { return };
            (q.session_id.clone(), store::answer_message(q), s.delivery_id(id))
        };
        let Ok(peer) = self.peer() else { return };
        let m = MessageSend {
            to: to.clone(),
            text,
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
                return;
            }
            Err(e) if gone(&e) => tracing::info!("{to} ended before the answer to {id} reached it: {}", e.message),
            Err(e) => tracing::info!(ms, "handed the answer to {id} to the node for {to}: {}", e.message),
            Ok(_) => tracing::info!(ms, "sent the answer to {id} to {to}"),
        }
        if let Some(s) = self.store.lock().await.as_mut() {
            s.sent(id);
        }
    }

    /// Whether it does its job: an answer it took and couldn't hand over is a problem until it's sent.
    async fn report(&self) {
        let unsent = self.store.lock().await.as_ref().map(Store::unsent).unwrap_or_default();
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

    /// One request on the socket, from the tool's server for `caller`.
    pub async fn op(self: &Arc<Self>, op: &str, caller: &str, args: Value) -> Result<Value, String> {
        let session_id = self.session_of(caller).await?;
        let now = Timestamp::now();
        match op {
            "ask" => {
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
        loop {
            let missing = self.missing.lock().await.sessions();
            for s in missing {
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
                if answered.taken {
                    let plugin = self.0.clone();
                    tokio::spawn(async move {
                        plugin.show(&a.session_id).await;
                        plugin.deliver(&a.form_id).await;
                    });
                }
                answer(&answered)
            }
            ext::method::PING => Ok(json!({})),
            _ => Err(RpcError::method_not_found(method)),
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
    let id = json!({"type": "object", "properties": {"id": {"type": "string"}}, "required": ["id"]});
    json!({"tools": [
        {
            "name": "ask",
            "description": "Ask your person something without stopping: the question shows on this session in their \
                apps, and the answer comes back to this session as a message. Carry on with what doesn't depend on it.",
            "inputSchema": {"type": "object", "properties": {
                "questions": {"type": "array", "minItems": 1, "maxItems": 4, "items": {"type": "object", "properties": {
                    "question": {"type": "string"},
                    "header": {"type": "string", "description": "A short label, up to 24 characters."},
                    "kind": {"type": "string", "enum": ["one", "many", "yesNo", "text", "done"], "description": "done: a step for the person to do, answered with one Done (no options needed) or a note."},
                    "options": {"type": "array", "maxItems": 8, "items": {"type": "object", "properties": {
                        "label": {"type": "string"}, "description": {"type": "string"},
                        "recommended": {"type": "boolean", "description": "true on the one option you recommend."},
                        "preview": {"type": "string", "description": "Text shown beside the option (monospace)."}
                    }, "required": ["label"]}},
                    "other": {"type": "boolean", "description": "They may answer in their own words (default true)."}
                }, "required": ["question", "kind"]}},
                "title": {"type": "string"},
                "topic": {"type": "string"},
                "priority": {"type": "string", "enum": ["low", "normal", "high"]},
                "to": {"type": "string", "description": "The handle of the one person who may answer."},
                "replaces": {"type": "string", "description": "The id of an open question of yours this one replaces."}
            }, "required": ["questions"]}
        },
        {
            "name": "status",
            "description": "This session's questions (or one, by id): open, answered (with the answer) or withdrawn.",
            "inputSchema": {"type": "object", "properties": {"id": {"type": "string"}}}
        },
        {"name": "cancel", "description": "Withdraw an open question of this session's.", "inputSchema": id}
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
