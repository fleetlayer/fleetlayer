//! Codex's app-server daemon. From 0.172 a plain `codex` TUI doesn't run its agent itself: it's a client of a shared
//! per-user daemon on a Unix socket (`$CODEX_HOME/app-server-control/app-server-control.sock`, JSON-RPC in WebSocket
//! text frames). The plugin attaches to that daemon as one more client, the way a second window would: it subscribes
//! to the person's threads (`thread/resume`), sees their status, turns and the approvals they wait on (server
//! requests, sent to every subscribed client; the first answer wins), and starts or steers a turn for the person
//! (`turn/start`, `turn/steer`).
//!
//! Only a daemon of this Unix user is ever reached: the socket and the link to it must belong to us. That's within
//! the node's trust boundary: any process of the user can open the same socket.
//!
//! The client answers only the server requests it understands (approvals and questions, when the person answers
//! them through Fleetlayer) and never the others (a ChatGPT token refresh, a dynamic tool call): the first answer
//! wins, so a wrong one from us would break the person's own client.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

/// The daemon's control socket for this user's Codex home (`$CODEX_HOME`, else `~/.codex`).
pub fn socket(codex_home: &Path) -> PathBuf {
    codex_home.join("app-server-control/app-server-control.sock")
}

/// Whether `path` (a link to the daemon's socket, and the socket it names) belongs to this Unix user: never attach
/// to another user's daemon.
pub fn ours(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let me = nix::unistd::Uid::current().as_raw();
    let link = std::fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let target = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if link.uid() != me || target.uid() != me {
        return Err(format!("{} belongs to another user", path.display()));
    }
    Ok(())
}

/// Something the daemon sent that isn't an answer to us.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    Notification {
        method: String,
        params: Value,
    },
    /// A request to the clients (an approval, a question): `id` is what the answer names.
    Request {
        id: Value,
        method: String,
        params: Value,
    },
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

/// A connection to the daemon. Dropping every clone ends it.
#[derive(Clone)]
pub struct Client {
    out: mpsc::UnboundedSender<String>,
    pending: Pending,
    next: Arc<AtomicU64>,
    /// Set when the daemon's side ends: the writer alone notices only on its next send.
    closed: Arc<std::sync::atomic::AtomicBool>,
}

impl Client {
    /// Connect over the socket at `path`, initialise as a client that sees human approvals, and pass on everything
    /// the daemon sends that isn't an answer.
    pub async fn connect(path: &Path, version: &str) -> Result<(Client, mpsc::UnboundedReceiver<Incoming>), String> {
        ours(path)?;
        let stream =
            tokio::net::UnixStream::connect(path).await.map_err(|e| format!("can't reach Codex's daemon: {e}"))?;
        let (ws, _) = tokio_tungstenite::client_async("ws://localhost/", stream)
            .await
            .map_err(|e| format!("Codex's daemon didn't take a WebSocket: {e}"))?;
        let (mut sink, mut source) = ws.split();
        let (out, mut out_rx) = mpsc::unbounded_channel::<String>();
        let (in_tx, in_rx) = mpsc::unbounded_channel();
        let pending: Pending = Arc::default();
        tokio::spawn(async move {
            while let Some(text) = out_rx.recv().await {
                if sink.send(Message::text(text)).await.is_err() {
                    return;
                }
            }
        });
        let p = pending.clone();
        let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let gone = closed.clone();
        tokio::spawn(async move {
            while let Some(Ok(msg)) = source.next().await {
                let text = match msg {
                    Message::Text(t) => t.to_string(),
                    Message::Close(_) => break,
                    _ => continue,
                };
                let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
                route(v, &p, &in_tx);
            }
            // Gone: whoever waits on an answer is told, and nothing more is sent.
            gone.store(true, Ordering::Relaxed);
            for (_, tx) in p.lock().expect("pending").drain() {
                let _ = tx.send(Err(format!("{NO_ANSWER}: the connection closed")));
            }
        });
        let client = Client { out, pending, next: Arc::new(AtomicU64::new(1)), closed };
        let init = json!({
            "clientInfo": {"name": "fleetlayer", "title": "Fleetlayer", "version": version},
            // Human approvals (a command the person must allow) reach only the clients that say they show them: the
            // person answers them through Fleetlayer as in the terminal.
            "capabilities": {"experimentalApi": true, "requiredHumanApproval": true},
        });
        client.call("initialize", init).await?;
        client.notify("initialized", json!({}));
        Ok((client, in_rx))
    }

    /// A request, and its answer (or the daemon's error, in a sentence).
    /// A request to the daemon. An error starting with [`NO_ANSWER`] means it may have been done: the connection closed
    /// or the daemon didn't answer in time; any other is the daemon's own refusal.
    pub async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().expect("pending").insert(id, tx);
        let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
        if self.is_closed() || self.out.send(line).is_err() {
            self.pending.lock().expect("pending").remove(&id);
            return Err(format!("{NO_ANSWER}: the connection closed"));
        }
        match tokio::time::timeout(Duration::from_secs(15), rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err(format!("{NO_ANSWER}: the connection closed")),
            Err(_) => {
                self.pending.lock().expect("pending").remove(&id);
                Err(format!("{NO_ANSWER} to {method} within 15 seconds"))
            }
        }
    }

    pub fn notify(&self, method: &str, params: Value) {
        let _ = self.out.send(json!({"jsonrpc": "2.0", "method": method, "params": params}).to_string());
    }

    /// Answer a request the daemon sent.
    pub fn respond(&self, id: &Value, result: Value) -> Result<(), String> {
        let line = json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string();
        self.out.send(line).map_err(|_| "Codex's daemon closed the connection".to_string())
    }

    pub fn is_closed(&self) -> bool {
        self.out.is_closed() || self.closed.load(Ordering::Relaxed)
    }
}

fn route(v: Value, pending: &Pending, incoming: &mpsc::UnboundedSender<Incoming>) {
    let method = v.get("method").and_then(Value::as_str).map(str::to_string);
    match (v.get("id"), method) {
        // An answer to us.
        (Some(id), None) => {
            let Some(id) = id.as_u64() else { return };
            let Some(tx) = pending.lock().expect("pending").remove(&id) else { return };
            let r = match v.get("error") {
                Some(e) => Err(e.get("message").and_then(Value::as_str).unwrap_or("an error").to_string()),
                None => Ok(v.get("result").cloned().unwrap_or(Value::Null)),
            };
            let _ = tx.send(r);
        }
        (Some(id), Some(method)) => {
            let params = v.get("params").cloned().unwrap_or(Value::Null);
            let _ = incoming.send(Incoming::Request { id: id.clone(), method, params });
        }
        (None, Some(method)) => {
            let params = v.get("params").cloned().unwrap_or(Value::Null);
            let _ = incoming.send(Incoming::Notification { method, params });
        }
        (None, None) => {}
    }
}

/// The input of a turn: the person's words, then each picture by its path.
pub fn input(text: &str, images: &[String]) -> Value {
    let mut items = vec![json!({"type": "text", "text": text, "text_elements": []})];
    items.extend(images.iter().map(|p| json!({"type": "localImage", "path": p})));
    Value::Array(items)
}

// ---------------------------------------------------------------- following the person's threads

use fleetlayer_protocol::ext::{
    self, BlockedPrompt, PromptKind, PromptOption, PromptQuestion, PromptTool, Status, Turn, TurnCause,
};

/// How long a thread with nothing happening stays listed: the daemon keeps threads loaded after their TUI closes. One a
/// running TUI shows stays listed however quiet it is: a session messaged once a day (a scheduler entry's daily review)
/// dropped off the list 12 hours after each turn, lost its channel, and the next day's message failed (sc-13363).
const QUIET_FOR: Duration = Duration::from_secs(12 * 3600);
/// How long a thread closed in Fleetlayer isn't followed again while it stays loaded. Codex unloads a thread nothing
/// holds after `thread_unload_delay_secs` (60 by default); one still loaded after this has another holder (a TUI
/// someone resumed by hand), so it's followed again.
const RELEASED_FOR: Duration = Duration::from_secs(5 * 60);
/// How long a thread that stopped working must stay idle before it's reported idle. From 0.178 Codex carries on
/// through a chain of turns (`rootTurnId`): one ends and the next starts a moment later, so the thread went idle for
/// an instant while still at work, and the session's parent was told it was done after its first line (sc-13257).
const SETTLE: Duration = Duration::from_secs(3);

/// The prefix of the message IDs this plugin gives the turns it starts, so their user message isn't taken for the
/// person typing.
const OURS: &str = "fleetlayer-";
/// How a message ID from a person starts (their phone, the dashboard), after [`OURS`]; a session's never does.
const PERSON: &str = "p_";

/// How [`Client::call`] starts an error that leaves it unknown whether the daemon did it.
pub const NO_ANSWER: &str = "Codex's daemon didn't answer";

/// Why words didn't go into a thread, as the node needs it: whether anything may have gone in.
#[derive(Debug, Clone, PartialEq)]
pub enum SayError {
    /// Not attached to the daemon, or no such thread: nothing went in, and typing it in is the way.
    NoChannel(String),
    /// Codex waits on an answer in the thread: nothing went in, and nothing should be typed into its question.
    Waiting(String),
    /// The daemon refused it: nothing went in.
    Refused(String),
    /// No answer: it may have gone in.
    Unsure(String),
}

impl std::fmt::Display for SayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SayError::NoChannel(m) | SayError::Waiting(m) | SayError::Refused(m) | SayError::Unsure(m) => {
                f.write_str(m)
            }
        }
    }
}

/// What the plugin knows of one of the person's threads.
#[derive(Debug, Clone)]
pub struct Thread {
    pub cwd: Option<String>,
    pub name: Option<String>,
    /// Its rollout file, as the daemon names it.
    pub path: Option<String>,
    /// The model it runs, and its token counts so far (`thread/tokenUsage/updated`).
    pub model: Option<String>,
    pub tokens: Option<crate::usage::Totals>,
    pub status: Status,
    /// The turn running now, which a steer names.
    pub turn_id: Option<String>,
    /// What it waits on: the daemon's request (its ID and method, to answer it) and the prompt it shows as.
    pub waiting: Option<Waiting>,
    /// A question the agent asked its person without stopping (`request_user_input_async`: an agent message with
    /// `delivery: "async"` and `questions`), until the person answers or writes to it (sc-13310).
    pub asked: Option<BlockedPrompt>,
    pub turn: Option<Turn>,
    /// What waits in the daemon's queue for this thread (`thread/queue/list`): put there by a client (the Codex app,
    /// another tool), run in order once the turn ends. Never the TUI's Tab queue, which only the TUI holds.
    pub queued: Vec<Queued>,
    /// The thread that spawned it, for a subagent: not a session of its own, and what it waits on shows on its
    /// parent's session.
    pub parent: Option<String>,
    pub last: std::time::Instant,
    /// When it went idle after working, until that's reported ([`SETTLE`]).
    pub idle_since: Option<std::time::Instant>,
}

impl Thread {
    /// The prompt it shows: what Codex waits on, else a question the agent asked while it carries on.
    pub fn prompt(&self) -> Option<BlockedPrompt> {
        self.waiting.as_ref().map(|w| w.prompt.clone()).or_else(|| self.asked.clone())
    }

    /// Its queue as `meta.queued` has it.
    pub fn messages(&self) -> Vec<ext::QueuedMessage> {
        self.queued.iter().map(Queued::message).collect()
    }
}

/// One item in the daemon's queue.
#[derive(Debug, Clone, PartialEq)]
pub struct Queued {
    pub id: String,
    /// As the daemon has it (`UserInput[]`), to steer it in unchanged.
    pub input: Value,
    pub client_id: Option<String>,
    pub at: jiff::Timestamp,
}

impl Queued {
    fn from(v: &Value, now: jiff::Timestamp) -> Option<Queued> {
        let id = v["id"].as_str()?.to_string();
        Some(Queued {
            at: uuid7_time(&id).unwrap_or(now),
            input: v["input"].clone(),
            client_id: v["clientUserMessageId"].as_str().map(str::to_string),
            id,
        })
    }

    /// As `meta.queued` has it: its words, with a line per picture.
    pub fn message(&self) -> ext::QueuedMessage {
        let text = self
            .input
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|i| match i["type"].as_str() {
                Some("text") => i["text"].as_str().map(str::to_string),
                Some("image" | "localImage") => Some("[picture]".into()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        ext::QueuedMessage { text, at: self.at, from: None, message_id: None }
    }
}

/// A subagent a thread spawned, as its rollout records the spawn (`spawn_agent`'s `CollabAgentToolCall`).
#[derive(Debug, Clone, PartialEq)]
pub struct Spawned {
    /// The child thread's ID, which is the subagent's `agentId`.
    pub id: String,
    pub nickname: Option<String>,
    /// What it was asked to do.
    pub prompt: Option<String>,
}

/// The subagents a thread's rollout says it spawned, in order, each once.
pub fn spawned(rollout: &Path) -> Vec<Spawned> {
    use std::io::BufRead;
    let Ok(f) = std::fs::File::open(rollout) else { return vec![] };
    let mut out: Vec<Spawned> = vec![];
    for line in std::io::BufReader::new(f).lines().map_while(Result::ok) {
        // Cheap first: most lines aren't spawns.
        if !line.contains("CollabAgentToolCall") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        let item = &v["payload"]["item"];
        if v["payload"]["type"] != "item_completed"
            || item["type"] != "CollabAgentToolCall"
            || item["tool"] != "spawn_agent"
        {
            continue;
        }
        let nicknames: HashMap<&str, &str> = item["receiver_agents"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| Some((a["thread_id"].as_str()?, a["agent_nickname"].as_str()?)))
            .collect();
        for id in item["receiver_thread_ids"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if out.iter().any(|s| s.id == id) {
                continue;
            }
            out.push(Spawned {
                id: id.to_string(),
                nickname: nicknames.get(id).map(|n| n.to_string()),
                prompt: item["prompt"].as_str().map(str::to_string),
            });
        }
    }
    out
}

/// What a subagent's own rollout says of it: the thread that spawned it (`parent_thread_id` on its first line), its
/// role when it has one, and whether its last turn has ended (a `task_complete` or `turn_aborted` after the last
/// `task_started`).
#[derive(Debug, Default, PartialEq)]
pub struct Child {
    pub parent: Option<String>,
    pub role: Option<String>,
    pub finished: bool,
}

pub fn child(rollout: &Path) -> Option<Child> {
    use std::io::BufRead;
    let mut lines = std::io::BufReader::new(std::fs::File::open(rollout).ok()?).lines().map_while(Result::ok);
    let first: Value = serde_json::from_str(&lines.next()?).ok()?;
    let meta = &first["payload"];
    let mut c = Child {
        parent: meta["parent_thread_id"].as_str().map(str::to_string),
        role: meta["agent_role"].as_str().filter(|r| !r.is_empty()).map(str::to_string),
        finished: false,
    };
    for line in lines {
        for (mark, ended) in [("\"task_started\"", false), ("\"task_complete\"", true), ("\"turn_aborted\"", true)] {
            if line.contains(mark) && line.contains("\"event_msg\"") {
                c.finished = ended;
            }
        }
    }
    Some(c)
}

/// Whose subagent a rollout is: the spawning thread's ID from its first line, or None for a thread of its own.
pub fn parent_of(rollout: &Path) -> Option<String> {
    use std::io::BufRead;
    let mut first = String::new();
    std::io::BufReader::new(std::fs::File::open(rollout).ok()?).read_line(&mut first).ok()?;
    serde_json::from_str::<Value>(&first).ok()?["payload"]["parent_thread_id"].as_str().map(str::to_string)
}

/// When a UUIDv7 (the daemon's queue IDs) was made: its first 48 bits are milliseconds since 1970.
pub fn uuid7_time(id: &str) -> Option<jiff::Timestamp> {
    let hex: String = id.chars().filter(|c| *c != '-').collect();
    if hex.len() != 32 || hex.as_bytes()[12] != b'7' {
        return None;
    }
    let ms = i64::from_str_radix(&hex[..12], 16).ok()?;
    jiff::Timestamp::from_millisecond(ms).ok()
}

#[derive(Debug, Clone)]
pub struct Waiting {
    pub request: Value,
    pub method: String,
    pub params: Value,
    pub prompt: BlockedPrompt,
}

/// What changed, for the plugin to report.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// Threads came or went, or a status changed: list again.
    Sessions,
    Prompt(String),
    Turn(String),
    /// A thread's queue changed (`Thread::queued`).
    Queued(String),
    /// Usage readings to publish (`codex.usage`, `codex.tokens`).
    Readings(Vec<fleetlayer_protocol::ext::Reading>),
}

/// How often usage readings go out while nothing changes, and at most how often a change of the rate limits does.
const USAGE_EVERY: Duration = Duration::from_secs(5 * 60);
const USAGE_AT_MOST: Duration = Duration::from_secs(60);

/// The account the daemon runs on, and when its readings last went out.
struct Usage {
    /// `account/read`, and `account/rateLimits/read` (its `accountId`: none for an API key).
    account: Value,
    limits: Value,
    usage_at: Option<std::time::Instant>,
    tokens_at: Option<std::time::Instant>,
    tokens_changed: bool,
    since: jiff::Timestamp,
}

impl Default for Usage {
    fn default() -> Self {
        Usage {
            account: Value::Null,
            limits: Value::Null,
            usage_at: None,
            tokens_at: None,
            tokens_changed: false,
            since: jiff::Timestamp::now(),
        }
    }
}

#[derive(Default)]
pub struct Follower {
    pub threads: Mutex<HashMap<String, Thread>>,
    /// Loaded threads that are no one's session: the daemon's own short-lived ones (a title's, `ephemeral`).
    ignored: Mutex<std::collections::HashSet<String>>,
    /// Threads closed in Fleetlayer, and when: not followed again for [`RELEASED_FOR`], so the daemon can unload them.
    released: Mutex<HashMap<String, std::time::Instant>>,
    client: Mutex<Option<Client>>,
    usage: Mutex<Usage>,
    /// The command lines of the Codex TUIs running now, from the last scan: a thread one of them names (`codex resume
    /// <id>`, as every start and resume through Fleetlayer opens it) is on someone's screen.
    tuis: Mutex<Vec<String>>,
}

impl Follower {
    fn client(&self) -> Result<Client, String> {
        self.client
            .lock()
            .expect("client")
            .clone()
            .filter(|c| !c.is_closed())
            .ok_or_else(|| "Fleetlayer isn't attached to Codex's daemon now".to_string())
    }

    /// The Codex TUIs running now (their command lines), from a scan of this user's processes.
    pub fn set_tuis(&self, tuis: Vec<String>) {
        *self.tuis.lock().expect("tuis") = tuis;
    }

    /// The threads worth listing: something happened lately, one waits on the person, or a running TUI shows it.
    pub fn listed(&self) -> Vec<(String, Thread)> {
        let tuis = self.tuis.lock().expect("tuis").clone();
        let shown = |id: &str| tuis.iter().any(|args| args.split_whitespace().any(|a| a == id));
        let threads = self.threads.lock().expect("threads");
        let mut out: Vec<(String, Thread)> = threads
            .iter()
            .filter(|(_, t)| t.parent.is_none())
            .filter(|(id, t)| {
                t.prompt().is_some() || t.status == Status::Working || t.last.elapsed() < QUIET_FOR || shown(id)
            })
            .map(|(id, t)| {
                let mut t = t.clone();
                // Still working, as far as anyone is told, until it has stayed idle a moment.
                if t.idle_since.is_some() {
                    t.status = Status::Working;
                }
                (id.clone(), t)
            })
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// A message from another session into a thread: as [`Follower::say`], or, while Codex waits on an answer in it,
    /// into the thread's own queue, taken once it carries on (the node passes a message to a waiting session only when
    /// its sender asked for that: `--queue`). `said`, `steered` or `queued`.
    pub async fn deliver(&self, thread: &str, text: &str, id: &str) -> Result<String, SayError> {
        let waiting = {
            let threads = self.threads.lock().expect("threads");
            let t =
                threads.get(thread).ok_or_else(|| SayError::NoChannel(format!("Codex has no thread {thread} here")))?;
            t.waiting.is_some()
        };
        if !waiting {
            return self.say(thread, text, &[], Some(id)).await;
        }
        let client = self.client().map_err(SayError::NoChannel)?;
        let add = json!({"threadId": thread, "input": input(text, &[]), "clientUserMessageId": format!("{OURS}{id}")});
        match client.call("thread/queue/add", add).await {
            Ok(_) => Ok("queued".into()),
            Err(e) if e.starts_with(NO_ANSWER) => Err(SayError::Unsure(e)),
            Err(e) => Err(SayError::Refused(e)),
        }
    }

    /// The person's words (and pictures) into a thread: a new turn when it's idle, steered into the running one when
    /// it works. `said` or `steered`.
    pub async fn say(&self, thread: &str, text: &str, images: &[String], id: Option<&str>) -> Result<String, SayError> {
        let client = self.client().map_err(SayError::NoChannel)?;
        let running = {
            let threads = self.threads.lock().expect("threads");
            let t =
                threads.get(thread).ok_or_else(|| SayError::NoChannel(format!("Codex has no thread {thread} here")))?;
            if t.waiting.is_some() {
                return Err(SayError::Waiting("Codex is waiting on an answer in this thread: answer it first".into()));
            }
            t.turn_id.clone()
        };
        let client_id = format!("{OURS}{}", id.unwrap_or("message"));
        if let Some(turn) = running {
            let steer = json!({"threadId": thread, "expectedTurnId": turn, "input": input(text, images),
                "clientUserMessageId": client_id});
            match client.call("turn/steer", steer).await {
                Ok(_) => return Ok("steered".into()),
                // it may have been steered in: starting a turn as well could say it twice (sc-9944)
                Err(e) if e.starts_with(NO_ANSWER) => return Err(SayError::Unsure(e)),
                // The turn ended meanwhile: a new one takes it.
                Err(_) => {}
            }
        }
        let start = json!({"threadId": thread, "input": input(text, images), "clientUserMessageId": client_id});
        match client.call("turn/start", start).await {
            Ok(_) => Ok("said".into()),
            Err(e) if e.starts_with(NO_ANSWER) => Err(SayError::Unsure(e)),
            Err(e) => Err(SayError::Refused(e)),
        }
    }

    /// Whether it's attached to the daemon now.
    pub fn attached(&self) -> bool {
        self.client().is_ok()
    }

    /// A new thread in `cwd` for a start, named after the tab, with Fleetlayer's MCP server in its config. Codex then
    /// opens it with `codex resume <id>`. A thread with no turn yet has no rollout to resume from; naming it writes
    /// one.
    pub async fn create(
        &self,
        cwd: &str,
        name: Option<&str>,
        mcp: Option<&ext::McpServer>,
        args: &[String],
    ) -> Result<String, String> {
        let client = self.client()?;
        let mut params = json!({"cwd": cwd});
        modes(&mut params, args);
        if let Some(m) = mcp {
            params["config"] = mcp_config(m);
        }
        let r = client.call("thread/start", params).await?;
        let id = r["thread"]["id"].as_str().ok_or("Codex's daemon answered thread/start without a thread")?.to_string();
        if let Some(name) = name {
            client.call("thread/name/set", json!({"threadId": id, "name": name})).await?;
        }
        // Followed at once, so the start finds it listed without waiting for the next look.
        self.attach_new(&client).await;
        Ok(id)
    }

    /// Fleetlayer's MCP server for an existing thread, before the TUI resumes it (`codex resume <id>`): resumed through
    /// the daemon with the server in its config. The daemon keeps a thread's config only while it runs, so a thread
    /// created with the server has lost it after a restart, and one the person started never had it.
    ///
    /// Both take the approval policy and sandbox that the harness's arguments in node.yaml (`args`) give: the TUI
    /// attaches to a thread the daemon already holds, so its own flags change nothing there.
    pub async fn give_mcp(&self, thread: &str, mcp: Option<&ext::McpServer>, args: &[String]) -> Result<(), String> {
        let client = self.client()?;
        // Let go of when it closed: followed again
        self.released.lock().expect("released").remove(thread);
        let mut params = json!({"threadId": thread, "excludeTurns": true});
        modes(&mut params, args);
        if let Some(m) = mcp {
            params["config"] = mcp_config(m);
        }
        client.call("thread/resume", params).await?;
        self.attach_new(&client).await;
        // Resumed now: listed at once, however long it had been quiet (it waited for the next turn or the next scan,
        // and messages to the resumed session failed meanwhile, sc-13363).
        if let Some(t) = self.threads.lock().expect("threads").get_mut(thread) {
            t.last = std::time::Instant::now();
        }
        Ok(())
    }

    /// Let go of `thread`, closed in Fleetlayer: unsubscribed, so the daemon unloads it once nothing else holds it (this
    /// plugin's own subscription kept a thread whose TUI had quit loaded, and listed, sc-12601), and not followed again
    /// while it stays loaded. A resume through Fleetlayer follows it again ([`Follower::give_mcp`]).
    pub async fn release(&self, thread: &str) -> Result<(), String> {
        self.released.lock().expect("released").insert(thread.to_string(), std::time::Instant::now());
        self.threads.lock().expect("threads").remove(thread);
        let client = self.client()?;
        client.call("thread/unsubscribe", json!({"threadId": thread})).await?;
        Ok(())
    }

    /// Stop the turn running in `thread`. `Err(None)`: no turn is running.
    pub async fn interrupt(&self, thread: &str) -> Result<(), Option<String>> {
        let client = self.client().map_err(Some)?;
        let turn = self.threads.lock().expect("threads").get(thread).and_then(|t| t.turn_id.clone()).ok_or(None)?;
        client.call("turn/interrupt", json!({"threadId": thread, "turnId": turn})).await.map(|_| ()).map_err(Some)
    }

    /// Read `thread`'s queue from the daemon. True when it changed.
    async fn queue_read(&self, client: &Client, thread: &str) -> bool {
        let Ok(r) = client.call("thread/queue/list", json!({"threadId": thread})).await else { return false };
        let now = jiff::Timestamp::now();
        let items: Vec<Queued> =
            r["data"].as_array().into_iter().flatten().filter_map(|v| Queued::from(v, now)).collect();
        let mut threads = self.threads.lock().expect("threads");
        let Some(t) = threads.get_mut(thread) else { return false };
        // An item keeps the time it was first seen with when its ID tells none.
        let items: Vec<Queued> = items
            .into_iter()
            .map(|mut q| {
                if let Some(old) = t.queued.iter().find(|o| o.id == q.id) {
                    q.at = old.at;
                }
                q
            })
            .collect();
        if t.queued == items {
            return false;
        }
        t.queued = items;
        true
    }

    /// Take what waits in `thread`'s queue into its running turn now, oldest first. Each item comes out of the queue
    /// before it's steered in, so it's never run twice; one the daemon had already started (the turn ended
    /// meanwhile) isn't there to take. When the steer fails because the turn ended, the same input starts the next
    /// turn, and what's left stays queued behind it: no item is ever lost.
    pub async fn send_now(&self, thread: &str) -> Result<(), String> {
        let client = self.client()?;
        self.queue_read(&client, thread).await;
        let (items, turn) = {
            let threads = self.threads.lock().expect("threads");
            let t = threads.get(thread).ok_or_else(|| format!("Codex has no thread {thread} here"))?;
            (t.queued.clone(), t.turn_id.clone())
        };
        for q in items {
            let r = client.call("thread/queue/delete", json!({"threadId": thread, "queuedSubmissionId": q.id})).await;
            if !r.as_ref().is_ok_and(|r| r["deleted"] == true) {
                continue; // started by the daemon already, or taken by another client
            }
            let mut params = json!({"threadId": thread, "input": q.input});
            if let Some(c) = &q.client_id {
                params["clientUserMessageId"] = json!(c);
            }
            if let Some(id) = &turn {
                let mut steer = params.clone();
                steer["expectedTurnId"] = json!(id);
                if client.call("turn/steer", steer).await.is_ok() {
                    continue;
                }
            }
            // No turn to steer into: this item starts the next one, and the rest stay queued behind it.
            if let Err(e) = client.call("turn/start", params).await {
                self.put_back(&client, thread, &q).await;
                return Err(format!("Codex took neither a steer nor a new turn, so it was put back in its queue: {e}"));
            }
            break;
        }
        self.queue_read(&client, thread).await;
        Ok(())
    }

    /// Put an item taken out of `thread`'s queue back at its head.
    async fn put_back(&self, client: &Client, thread: &str, q: &Queued) {
        let client_id = q.client_id.clone().unwrap_or_else(|| format!("{OURS}requeued"));
        let add = json!({"threadId": thread, "input": q.input, "clientUserMessageId": client_id});
        let Ok(r) = client.call("thread/queue/add", add).await else { return };
        let Some(id) = r["queuedSubmission"]["id"].as_str() else { return };
        let Ok(list) = client.call("thread/queue/list", json!({"threadId": thread})).await else { return };
        let mut ids = vec![json!(id)];
        ids.extend(list["data"].as_array().into_iter().flatten().map(|v| v["id"].clone()).filter(|v| v != id));
        let _ = client.call("thread/queue/reorder", json!({"threadId": thread, "queuedSubmissionIds": ids})).await;
    }

    /// Answer the prompt `prompt` showing in `thread`. `Err(None)`: that prompt isn't showing any more.
    pub async fn answer(
        &self,
        thread: &str,
        prompt: &str,
        answers: &[ext::PromptAnswer],
    ) -> Result<(), Option<String>> {
        let client = self.client().map_err(Some)?;
        let (w, asked) = {
            let threads = self.threads.lock().expect("threads");
            let t = threads.get(thread).ok_or(None)?;
            (t.waiting.clone().filter(|w| w.prompt.id == prompt), t.asked.clone().filter(|a| a.id == prompt))
        };
        // A question asked without stopping has no request to answer: the answer goes in as the person's message.
        if let Some(a) = asked.filter(|_| w.is_none()) {
            let text = async_answer(&a, answers).map_err(Some)?;
            let id = format!("{PERSON}answer/{}", a.id);
            self.say(thread, &text, &[], Some(&id)).await.map_err(|e| Some(e.to_string()))?;
            if let Some(t) = self.threads.lock().expect("threads").get_mut(thread) {
                t.asked.take_if(|x| x.id == prompt);
            }
            return Ok(());
        }
        let w = w.ok_or(None)?;
        let result = decision(&w, answers).map_err(Some)?;
        client.respond(&w.request, result).map_err(Some)?;
        if let Some(t) = self.threads.lock().expect("threads").get_mut(thread) {
            t.waiting = None;
        }
        Ok(())
    }

    /// Attach to the daemon at `path` and follow its threads until the connection ends. It's detached then, so a
    /// start or resume brings the daemon up again instead of calling the old one.
    pub async fn follow(&self, path: &Path, version: &str, changed: impl FnMut(Change)) -> Result<(), String> {
        let r = self.follow_one(path, version, changed).await;
        *self.client.lock().expect("client") = None;
        r
    }

    async fn follow_one(&self, path: &Path, version: &str, mut changed: impl FnMut(Change)) -> Result<(), String> {
        let (client, mut incoming) = Client::connect(path, version).await?;
        *self.client.lock().expect("client") = Some(client.clone());
        // Counting starts again with each connection: its totals are this connection's.
        *self.usage.lock().expect("usage") = Usage::default();
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    if client.is_closed() {
                        return Err("Codex's daemon closed the connection".into());
                    }
                    if self.attach_new(&client).await | self.settled() {
                        changed(Change::Sessions);
                    }
                    let readings = self.usage_due(&client).await;
                    if !readings.is_empty() {
                        changed(Change::Readings(readings));
                    }
                }
                msg = incoming.recv() => {
                    let Some(msg) = msg else { return Err("Codex's daemon closed the connection".into()) };
                    if let Incoming::Notification { method, params } = &msg
                        && method == "account/rateLimits/updated"
                    {
                        if let Some(r) = self.limits_changed(&params["rateLimits"]) {
                            changed(Change::Readings(vec![r]));
                        }
                        continue;
                    }
                    // The queue is read again when the daemon says it changed, and when a turn starts (one of its items
                    // may have started it).
                    let requeue = match &msg {
                        Incoming::Notification { method, params }
                            if method == "thread/queue/changed" || method == "turn/started" =>
                        {
                            params["threadId"].as_str().map(str::to_string)
                        }
                        _ => None,
                    };
                    for c in self.take(msg) {
                        changed(c);
                    }
                    if let Some(t) = requeue
                        && self.queue_read(&client, &t).await
                    {
                        changed(Change::Queued(t));
                    }
                }
            }
        }
    }

    /// Whether a thread that went idle has stayed so for [`SETTLE`]: it's idle now as it's listed.
    fn settled(&self) -> bool {
        let mut any = false;
        for t in self.threads.lock().expect("threads").values_mut() {
            if t.idle_since.is_some_and(|at| at.elapsed() >= SETTLE) {
                t.idle_since = None;
                any = true;
            }
        }
        any
    }

    /// The readings due now: the account's usage every [`USAGE_EVERY`] (read again from the daemon), and its token
    /// totals as often while they change.
    async fn usage_due(&self, client: &Client) -> Vec<fleetlayer_protocol::ext::Reading> {
        let mut out = vec![];
        let due = |at: Option<std::time::Instant>| at.is_none_or(|t| t.elapsed() >= USAGE_EVERY);
        let usage_due = due(self.usage.lock().expect("usage").usage_at);
        if usage_due {
            let account = client.call("account/read", json!({})).await.unwrap_or(Value::Null);
            let limits = client.call("account/rateLimits/read", json!({})).await.unwrap_or(Value::Null);
            let mut u = self.usage.lock().expect("usage");
            u.usage_at = Some(std::time::Instant::now());
            u.account = account;
            u.limits = limits;
            out.extend(crate::usage::codex_usage(&u.account, &u.limits));
        }
        // The threads' totals, read before the usage lock is taken (never the two the other way round).
        let mut models: std::collections::BTreeMap<String, crate::usage::Totals> = Default::default();
        for t in self.threads.lock().expect("threads").values() {
            if let Some(n) = &t.tokens {
                let m = models.entry(t.model.clone().unwrap_or_else(|| "unknown".into())).or_default();
                m.input += n.input;
                m.output += n.output;
                m.cache_read += n.cache_read;
                m.cache_write += n.cache_write;
            }
        }
        let mut u = self.usage.lock().expect("usage");
        if u.tokens_changed && due(u.tokens_at) {
            u.tokens_changed = false;
            u.tokens_at = Some(std::time::Instant::now());
            // An API key names no account: its totals go under one key of their own.
            let key = u.limits["accountId"].as_str().filter(|k| !k.is_empty()).unwrap_or("api-key").to_string();
            out.push(crate::usage::tokens_reading("codex", &key, u.since, &models));
        }
        out
    }

    /// The rate limits changed: a `codex.usage` reading, at most once every [`USAGE_AT_MOST`].
    fn limits_changed(&self, snapshot: &Value) -> Option<fleetlayer_protocol::ext::Reading> {
        let mut u = self.usage.lock().expect("usage");
        if !u.limits.is_object() {
            return None; // not read yet: the first look reads it all
        }
        u.limits["rateLimits"] = snapshot.clone();
        if u.usage_at.is_some_and(|t| t.elapsed() < USAGE_AT_MOST) {
            return None;
        }
        let r = crate::usage::codex_usage(&u.account, &u.limits)?;
        u.usage_at = Some(std::time::Instant::now());
        Some(r)
    }

    /// Subscribe to the loaded threads not followed yet. A thread that has had no turn has no rollout and can't be
    /// subscribed to yet: it's tried again on the next tick. True when the set changed.
    async fn attach_new(&self, client: &Client) -> bool {
        let Ok(list) = client.call("thread/loaded/list", json!({})).await else { return false };
        let loaded: Vec<String> =
            list["data"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect();
        let mut changed = false;
        {
            let mut threads = self.threads.lock().expect("threads");
            let before = threads.len();
            threads.retain(|id, _| loaded.contains(id));
            changed |= threads.len() != before;
            self.ignored.lock().expect("ignored").retain(|id| loaded.contains(id));
            self.released.lock().expect("released").retain(|id, at| loaded.contains(id) && at.elapsed() < RELEASED_FOR);
        }
        for id in loaded {
            if self.threads.lock().expect("threads").contains_key(&id)
                || self.ignored.lock().expect("ignored").contains(&id)
                || self.released.lock().expect("released").contains_key(&id)
            {
                continue;
            }
            let Ok(r) = client.call("thread/resume", json!({"threadId": id, "excludeTurns": true})).await else {
                continue;
            };
            let thread = &r["thread"];
            if thread["ephemeral"] == true {
                self.ignored.lock().expect("ignored").insert(id);
                continue;
            }
            let updated = thread["updatedAt"].as_i64().unwrap_or(0);
            let age = jiff::Timestamp::now().as_second().saturating_sub(updated).max(0) as u64;
            let last =
                std::time::Instant::now().checked_sub(Duration::from_secs(age)).unwrap_or_else(std::time::Instant::now);
            let t = Thread {
                cwd: r["cwd"].as_str().or(thread["cwd"].as_str()).map(str::to_string),
                path: thread["path"].as_str().map(str::to_string),
                model: r["model"].as_str().or(thread["model"].as_str()).map(str::to_string),
                tokens: None,
                name: thread["name"].as_str().filter(|n| !n.is_empty()).map(str::to_string),
                status: status_of(&thread["status"]),
                turn_id: None,
                waiting: None,
                asked: None,
                turn: None,
                queued: vec![],
                parent: thread["parentThreadId"].as_str().map(str::to_string),
                last,
                idle_since: None,
            };
            self.threads.lock().expect("threads").insert(id.clone(), t);
            self.queue_read(client, &id).await;
            changed = true;
        }
        changed
    }

    /// What one message from the daemon changes.
    fn take(&self, msg: Incoming) -> Vec<Change> {
        let mut threads = self.threads.lock().expect("threads");
        match msg {
            Incoming::Request { id, method, params } => {
                let Some(thread) = params["threadId"].as_str().map(str::to_string) else { return vec![] };
                // A subagent's approval shows on the session that spawned it.
                let thread = threads.get(&thread).and_then(|t| t.parent.clone()).unwrap_or(thread);
                let Some(t) = threads.get_mut(&thread) else { return vec![] };
                let Some(prompt) = prompt_of(&id, &method, &params) else { return vec![] };
                t.waiting = Some(Waiting { request: id, method, params, prompt });
                t.last = std::time::Instant::now();
                vec![Change::Prompt(thread)]
            }
            Incoming::Notification { method, params } => {
                let Some(thread) = params["threadId"]
                    .as_str()
                    .map(str::to_string)
                    .or_else(|| params["thread"]["id"].as_str().map(str::to_string))
                else {
                    return vec![];
                };
                if method == "thread/started" {
                    return vec![Change::Sessions]; // picked up on the next tick, once it can be subscribed to
                }
                // A subagent's prompt was answered: it showed on its parent's session.
                let thread = match threads.get(&thread).and_then(|t| t.parent.clone()) {
                    Some(parent) if method == "serverRequest/resolved" => parent,
                    _ => thread,
                };
                let Some(t) = threads.get_mut(&thread) else { return vec![] };
                t.last = std::time::Instant::now();
                match method.as_str() {
                    "turn/started" => {
                        t.turn_id = params["turn"]["id"].as_str().map(str::to_string);
                        vec![]
                    }
                    "turn/completed" => {
                        t.turn_id = None;
                        vec![]
                    }
                    // The thread's totals so far: its own count, summed into the account's (`codex.tokens`).
                    "thread/tokenUsage/updated" => {
                        t.tokens = Some(crate::usage::codex_totals(&params["tokenUsage"]["total"]));
                        self.usage.lock().expect("usage").tokens_changed = true;
                        vec![]
                    }
                    "thread/status/changed" => {
                        let s = status_of(&params["status"]);
                        if s == t.status {
                            return vec![];
                        }
                        let was = std::mem::replace(&mut t.status, s);
                        if s == Status::Idle && was == Status::Working {
                            // Reported once it has stayed idle ([`Follower::settled`]).
                            t.idle_since = Some(std::time::Instant::now());
                            return vec![];
                        }
                        let settling = t.idle_since.take().is_some();
                        // Working again before its idle was reported: nobody saw it stop.
                        if settling && s == Status::Working {
                            return vec![];
                        }
                        vec![Change::Sessions]
                    }
                    "serverRequest/resolved" => {
                        let same = t.waiting.as_ref().is_some_and(|w| w.request == params["requestId"]);
                        if !same {
                            return vec![];
                        }
                        t.waiting = None;
                        vec![Change::Prompt(thread)]
                    }
                    "thread/name/updated" => {
                        t.name = params["name"].as_str().or(params["threadName"].as_str()).map(str::to_string);
                        vec![Change::Sessions]
                    }
                    // A question the agent asked its person while it carries on.
                    "item/completed" if params["item"]["type"] == "agentMessage" => {
                        let Some(asked) = asked_of(&params["item"]) else { return vec![] };
                        t.asked = Some(asked);
                        vec![Change::Prompt(thread)]
                    }
                    // A user message the person typed (in the TUI or another client), not one of ours.
                    "item/started" if params["item"]["type"] == "userMessage" => {
                        let client = params["item"]["clientId"].as_str();
                        let ours = client.is_some_and(|c| c.starts_with(OURS));
                        // The person's own words (typed, or sent from their phone or dashboard) take the place of an
                        // answer to a question asked meanwhile; another session's message doesn't.
                        let person = !ours || client.is_some_and(|c| c[OURS.len()..].starts_with(PERSON));
                        let mut out = vec![];
                        if person && t.asked.take().is_some() {
                            out.push(Change::Prompt(thread.clone()));
                        }
                        if ours {
                            return out;
                        }
                        let at = jiff::Timestamp::now();
                        t.turn = Some(Turn { cause: TurnCause::Person, at, from: None, detail: Some("typed".into()) });
                        out.push(Change::Turn(thread));
                        out
                    }
                    _ => vec![],
                }
            }
        }
    }
}

/// A thread's config naming Fleetlayer's MCP server.
/// The approval policy and sandbox Codex's command-line flags in `args` ask for, put into a `thread/start` or
/// `thread/resume`. Bypass (`--dangerously-bypass-approvals-and-sandbox`, `--yolo`) is approval `never` with no
/// sandbox, which is also what makes Codex skip MCP tool approvals. Flags that aren't given leave Codex's own config to
/// decide.
pub fn modes(params: &mut Value, args: &[String]) {
    let mut it = args.iter().map(String::as_str);
    while let Some(a) = it.next() {
        let (flag, inline) = match a.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f, Some(v)),
            _ => (a, None),
        };
        match flag {
            "--dangerously-bypass-approvals-and-sandbox" | "--yolo" => {
                params["approvalPolicy"] = json!("never");
                params["sandbox"] = json!("danger-full-access");
            }
            "-a" | "--ask-for-approval" => {
                if let Some(v) = inline.or_else(|| it.next()) {
                    params["approvalPolicy"] = json!(v);
                }
            }
            "-s" | "--sandbox" => {
                if let Some(v) = inline.or_else(|| it.next()) {
                    params["sandbox"] = json!(v);
                }
            }
            _ => {}
        }
    }
}

fn mcp_config(m: &ext::McpServer) -> Value {
    json!({"mcp_servers": {"fleetlayer": {"command": m.command, "args": m.args, "env": m.env}}})
}

fn status_of(v: &Value) -> Status {
    match v["type"].as_str() {
        Some("idle") => Status::Idle,
        Some("active") => {
            let waiting = v["activeFlags"].as_array().is_some_and(|f| !f.is_empty());
            if waiting { Status::Blocked } else { Status::Working }
        }
        _ => Status::Unknown,
    }
}

/// A command's or a file change's choices: the two the TUI always offers (its others, such as "don't ask again", depend
/// on the request, so they're left to the TUI).
const APPROVE: [&str; 2] = ["Yes", "No"];

/// An agent message that asks its person something without stopping (`request_user_input_async`) as a prompt:
/// each question with its options, and room to type something else.
fn asked_of(item: &Value) -> Option<BlockedPrompt> {
    if item["delivery"] != "async" {
        return None;
    }
    let questions: Vec<PromptQuestion> = item["questions"]
        .as_array()?
        .iter()
        .filter_map(|q| {
            let title = q["title"].as_str().filter(|t| !t.trim().is_empty())?;
            let mut options: Vec<PromptOption> = q["options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .enumerate()
                .map(|(i, l)| PromptOption { n: i as u32 + 1, label: l.into(), description: None, preview: None })
                .collect();
            let n = options.len() as u32 + 1;
            options.push(PromptOption { n, label: "Type something".into(), description: None, preview: None });
            Some(PromptQuestion {
                header: String::new(),
                question: title.into(),
                multi_select: false,
                options,
                other: Some(n),
            })
        })
        .collect();
    if questions.is_empty() {
        return None;
    }
    Some(BlockedPrompt {
        id: format!("codex-ask-{}", item["id"].as_str().unwrap_or("question")),
        kind: PromptKind::Question,
        at: jiff::Timestamp::now(),
        source: "hook".into(),
        questions,
        tool: None,
        plan: None,
        options: vec![],
        options_from: None,
        asked_by: None,
        warning: None,
        tool_use_id: None,
        keeps_working: true,
    })
}

/// The person's answers to a question asked without stopping, as the message that answers it: the option picked or
/// the words typed, and with several questions each under its own.
fn async_answer(asked: &BlockedPrompt, answers: &[ext::PromptAnswer]) -> Result<String, String> {
    let qs = &asked.questions;
    if answers.len() != qs.len() {
        return Err(format!("this takes {} answers, one per question", qs.len()));
    }
    let mut out = vec![];
    for (q, a) in qs.iter().zip(answers) {
        let pick = a.pick.or_else(|| a.picks.first().copied());
        let said = match (pick, a.text.as_deref().map(str::trim)) {
            (_, Some(text)) if !text.is_empty() => text.to_string(),
            (Some(n), _) if Some(n) != q.other => q
                .options
                .iter()
                .find(|o| o.n == n)
                .map(|o| o.label.clone())
                .ok_or_else(|| format!("that question has no option {n}"))?,
            _ => return Err("pick one of its options or type an answer".into()),
        };
        out.push(if qs.len() == 1 { said } else { format!("{}\n{said}", q.question) });
    }
    Ok(out.join("\n\n"))
}

/// A request from the daemon as a prompt the person can answer, or `None` for one that isn't for the person.
fn prompt_of(id: &Value, method: &str, params: &Value) -> Option<BlockedPrompt> {
    let pid = format!(
        "codex-{}",
        match id {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        }
    );
    let options = |labels: &[&str]| -> Vec<PromptOption> {
        labels
            .iter()
            .enumerate()
            .map(|(i, l)| PromptOption { n: i as u32 + 1, label: (*l).into(), description: None, preview: None })
            .collect()
    };
    let base = |kind, tool, questions, opts: Vec<PromptOption>| BlockedPrompt {
        id: pid.clone(),
        kind,
        at: jiff::Timestamp::now(),
        source: "hook".into(),
        questions,
        tool,
        plan: None,
        options_from: (!opts.is_empty()).then(|| "hook".to_string()),
        options: opts,
        asked_by: None,
        warning: None,
        tool_use_id: None,
        keeps_working: false,
    };
    let reason = params["reason"].as_str().unwrap_or("").to_string();
    match method {
        "item/commandExecution/requestApproval" => {
            let input = json!({"command": params["command"], "description": reason, "cwd": params["cwd"]});
            Some(base(
                PromptKind::Permission,
                Some(PromptTool { name: "shell".into(), input, ..Default::default() }),
                vec![],
                options(&APPROVE),
            ))
        }
        "item/fileChange/requestApproval" => {
            let input = json!({"description": reason, "path": params["grantRoot"]});
            Some(base(
                PromptKind::Permission,
                Some(PromptTool { name: "apply_patch".into(), input, ..Default::default() }),
                vec![],
                options(&APPROVE),
            ))
        }
        // Wider permissions: shown, answered in Codex (what's granted is a profile, not a choice).
        "item/permissions/requestApproval" => {
            let input = json!({"description": reason, "permissions": params["permissions"]});
            Some(base(
                PromptKind::Permission,
                Some(PromptTool { name: "permissions".into(), input, ..Default::default() }),
                vec![],
                vec![],
            ))
        }
        "item/tool/requestUserInput" => {
            let questions = params["questions"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|q| {
                    let labels: Vec<&str> =
                        q["options"].as_array().into_iter().flatten().filter_map(|o| o["label"].as_str()).collect();
                    let mut opts: Vec<PromptOption> = labels
                        .iter()
                        .zip(q["options"].as_array().into_iter().flatten())
                        .enumerate()
                        .map(|(i, (l, o))| PromptOption {
                            n: i as u32 + 1,
                            label: (*l).into(),
                            description: o["description"].as_str().filter(|d| !d.is_empty()).map(str::to_string),
                            preview: None,
                        })
                        .collect();
                    // Free text: Codex's "other", or a question with no options at all.
                    let free = q["isOther"].as_bool().unwrap_or(false) || opts.is_empty();
                    let other = free.then(|| {
                        let n = opts.len() as u32 + 1;
                        opts.push(PromptOption { n, label: "Type something".into(), description: None, preview: None });
                        n
                    });
                    PromptQuestion {
                        header: q["header"].as_str().unwrap_or("").into(),
                        question: q["question"].as_str().unwrap_or("").into(),
                        multi_select: false,
                        options: opts,
                        other,
                    }
                })
                .collect();
            Some(base(PromptKind::Question, None, questions, vec![]))
        }
        // An MCP tool's approval, a server's form or a link (crate::elicit).
        "mcpServer/elicitation/request" => {
            let e = crate::elicit::shown(params);
            Some(base(e.kind, e.tool, e.questions, e.options))
        }
        // Not for the person (a token refresh, a dynamic tool call): never shown, never answered.
        _ => None,
    }
}

/// The daemon's answer for a prompt the person answered.
fn decision(w: &Waiting, answers: &[ext::PromptAnswer]) -> Result<Value, String> {
    let pick = |a: &ext::PromptAnswer| a.pick.or_else(|| a.picks.first().copied());
    match w.method.as_str() {
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
            let d = match answers.first().and_then(pick) {
                Some(1) => "accept",
                Some(2) => "decline",
                _ => return Err("pick 1 (Yes) or 2 (No)".into()),
            };
            Ok(json!({"decision": d}))
        }
        "item/tool/requestUserInput" => {
            let questions: Vec<&Value> = w.params["questions"].as_array().into_iter().flatten().collect();
            if answers.len() != questions.len() {
                return Err(format!("this takes {} answers, one per question", questions.len()));
            }
            let mut out = serde_json::Map::new();
            for ((q, a), shown) in questions.iter().zip(answers).zip(&w.prompt.questions) {
                let qid = q["id"].as_str().unwrap_or("").to_string();
                let value = match (pick(a), &a.text) {
                    (_, Some(text)) if shown.other.is_some() => text.clone(),
                    (Some(n), None) if Some(n) != shown.other => shown
                        .options
                        .iter()
                        .find(|o| o.n == n)
                        .map(|o| o.label.clone())
                        .ok_or_else(|| format!("question {qid} has no option {n}"))?,
                    _ => return Err(format!("question {qid} takes one of its options or, where offered, text")),
                };
                out.insert(qid, json!({"answers": [value]}));
            }
            Ok(json!({"answers": out}))
        }
        "mcpServer/elicitation/request" => crate::elicit::response(&w.params, answers),
        _ => Err("this one is answered in Codex".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A daemon for tests: answers initialize and records what it's sent, then sends one approval request.
    async fn fake_daemon(dir: &Path) -> (PathBuf, mpsc::UnboundedReceiver<Value>) {
        let path = dir.join("app-server-control.sock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let (seen_tx, seen) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let (mut sink, mut source) = ws.split();
            while let Some(Ok(Message::Text(t))) = source.next().await {
                let v: Value = serde_json::from_str(&t).unwrap();
                let _ = seen_tx.send(v.clone());
                match v["method"].as_str() {
                    Some("initialize") => {
                        let answer = json!({"id": v["id"], "result": {"userAgent": "codex"}});
                        sink.send(Message::text(answer.to_string())).await.unwrap();
                        let ask = json!({"id": 0, "method": "item/commandExecution/requestApproval",
                            "params": {"threadId": "t1", "turnId": "u1", "itemId": "i1", "command": "rm -rf build", "startedAtMs": 1}});
                        sink.send(Message::text(ask.to_string())).await.unwrap();
                        let refresh = json!({"id": 1, "method": "account/chatgptAuthTokens/refresh", "params": {}});
                        sink.send(Message::text(refresh.to_string())).await.unwrap();
                    }
                    Some("thread/loaded/list") => {
                        let answer = json!({"id": v["id"], "result": {"data": ["t1"]}});
                        sink.send(Message::text(answer.to_string())).await.unwrap();
                    }
                    Some("turn/steer") => {
                        let answer = json!({"id": v["id"], "error": {"code": -32600, "message": "no turn is running"}});
                        sink.send(Message::text(answer.to_string())).await.unwrap();
                    }
                    _ => {}
                }
            }
        });
        (path, seen)
    }

    #[tokio::test]
    async fn attaches_calls_and_answers_what_it_understands() {
        let d = tempfile::tempdir().unwrap();
        let (path, mut seen) = fake_daemon(d.path()).await;
        let (client, mut incoming) = Client::connect(&path, "0.0.0").await.unwrap();
        let init = seen.recv().await.unwrap();
        assert_eq!(init["params"]["capabilities"]["requiredHumanApproval"], true, "human approvals reach it");
        assert_eq!(seen.recv().await.unwrap()["method"], "initialized");
        assert_eq!(client.call("thread/loaded/list", json!({})).await.unwrap()["data"][0], "t1");
        assert_eq!(client.call("turn/steer", json!({})).await.unwrap_err(), "no turn is running");
        // The daemon's requests come through as such; answering one names its ID.
        let Incoming::Request { id, method, params } = incoming.recv().await.unwrap() else { panic!() };
        assert_eq!(
            (method.as_str(), params["command"].as_str()),
            ("item/commandExecution/requestApproval", Some("rm -rf build"))
        );
        client.respond(&id, json!({"decision": "accept"})).unwrap();
        // Skip the calls above, then the answer.
        let answer = loop {
            let v = seen.recv().await.unwrap();
            if v.get("result").is_some() {
                break v;
            }
        };
        assert_eq!((answer["id"].as_i64(), answer["result"]["decision"].as_str()), (Some(0), Some("accept")));
    }

    /// A daemon with a queue for thread `t`: `steer` and `start` say whether those calls succeed, and `taken` names an
    /// item the daemon starts itself just before Fleetlayer's delete reaches it.
    struct Queue {
        items: Vec<Value>,
        /// None: the connection closes on a steer, before any answer.
        steer: Option<bool>,
        start: bool,
        taken: Option<String>,
    }

    async fn queue_daemon(dir: &Path, q: Queue) -> (Follower, mpsc::UnboundedReceiver<Value>) {
        let path = dir.join("app-server-control.sock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let (seen_tx, seen) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut q = q;
            let (stream, _) = listener.accept().await.unwrap();
            let ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let (mut sink, mut source) = ws.split();
            let mut n = 0;
            while let Some(Ok(Message::Text(t))) = source.next().await {
                let v: Value = serde_json::from_str(&t).unwrap();
                let p = &v["params"];
                let method = v["method"].as_str().unwrap_or_default().to_string();
                if method != "initialized" {
                    let _ = seen_tx.send(json!({"method": method, "params": p}));
                }
                let r: Result<Value, &str> = match method.as_str() {
                    "initialize" => Ok(json!({})),
                    "thread/queue/list" => Ok(json!({"data": q.items})),
                    "thread/queue/delete" => {
                        let id = p["queuedSubmissionId"].as_str().unwrap();
                        let before = q.items.len();
                        q.items.retain(|i| i["id"] != id);
                        Ok(json!({"deleted": before != q.items.len() && q.taken.as_deref() != Some(id)}))
                    }
                    "turn/steer" if q.steer == Some(true) => Ok(json!({"turnId": p["expectedTurnId"]})),
                    "turn/steer" if q.steer.is_none() => break,
                    "turn/steer" => Err("no active turn to steer"),
                    "turn/start" if q.start => Ok(json!({"turn": {"id": "u2"}})),
                    "turn/start" => Err("thread already has an active or pending turn"),
                    "thread/queue/add" => {
                        n += 1;
                        let item = json!({"id": format!("back-{n}"), "input": p["input"],
                            "clientUserMessageId": p["clientUserMessageId"]});
                        q.items.push(item.clone());
                        Ok(json!({"queuedSubmission": item}))
                    }
                    "thread/queue/reorder" => {
                        let ids = p["queuedSubmissionIds"].as_array().unwrap().clone();
                        let mut items = q.items.clone();
                        items.sort_by_key(|i| ids.iter().position(|x| *x == i["id"]));
                        q.items = items;
                        Ok(json!({}))
                    }
                    "thread/loaded/list" => Ok(json!({"data": ["t"]})),
                    "thread/unsubscribe" => Ok(json!({"status": "unsubscribed"})),
                    "thread/resume" => {
                        Ok(json!({"thread": {"id": "t", "updatedAt": jiff::Timestamp::now().as_second(),
                                                            "status": {"type": "idle"}}}))
                    }
                    _ => continue,
                };
                let answer = match r {
                    Ok(result) => json!({"id": v["id"], "result": result}),
                    Err(m) => json!({"id": v["id"], "error": {"code": -32600, "message": m}}),
                };
                sink.send(Message::text(answer.to_string())).await.unwrap();
            }
        });
        let (client, _incoming) = Client::connect(&path, "0.0.0").await.unwrap();
        let f = Follower::default();
        *f.client.lock().unwrap() = Some(client);
        let t = Thread {
            cwd: None,
            name: None,
            path: None,
            model: None,
            tokens: None,
            status: Status::Working,
            turn_id: Some("u1".into()),
            waiting: None,
            asked: None,
            turn: None,
            queued: vec![],
            parent: None,
            last: std::time::Instant::now(),
            idle_since: None,
        };
        f.threads.lock().unwrap().insert("t".into(), t);
        (f, seen)
    }

    /// A thread left quiet past [`QUIET_FOR`] drops off the list, unless a running TUI shows it: a session messaged once
    /// a day kept losing its channel 12 hours after each turn, and the next day's scheduled message failed (sc-13363).
    #[test]
    fn a_quiet_thread_a_tui_shows_stays_listed() {
        let f = Follower::default();
        let id = "019b0c2e-1111-7000-8000-000000000001";
        let quiet = std::time::Instant::now().checked_sub(QUIET_FOR + Duration::from_secs(60)).unwrap();
        let t = Thread {
            cwd: None,
            name: None,
            path: None,
            model: None,
            tokens: None,
            status: Status::Idle,
            turn_id: None,
            waiting: None,
            asked: None,
            turn: None,
            queued: vec![],
            parent: None,
            last: quiet,
            idle_since: None,
        };
        f.threads.lock().unwrap().insert(id.into(), t);
        assert!(f.listed().is_empty(), "quiet, and no TUI shows it");
        f.set_tuis(vec![format!("/opt/homebrew/bin/codex --remote unix:///x.sock resume {id}")]);
        assert_eq!(f.listed().len(), 1, "a TUI shows it: still listed");
        f.set_tuis(vec![format!("codex resume {id}-other"), "codex".into()]);
        assert!(f.listed().is_empty(), "only a TUI naming the whole ID counts");
    }

    /// A closed Codex session's thread is let go of: unsubscribed, no longer listed, and not followed again while the
    /// daemon still has it loaded, until a resume through Fleetlayer follows it again (sc-12601).
    #[tokio::test]
    async fn a_closed_thread_is_let_go_of_until_it_is_resumed() {
        let d = tempfile::tempdir().unwrap();
        let q = Queue { items: vec![], steer: Some(false), start: false, taken: None };
        let (f, mut seen) = queue_daemon(d.path(), q).await;
        assert_eq!(f.listed().len(), 1);
        f.release("t").await.unwrap();
        assert!(f.listed().is_empty(), "no longer listed");
        assert!(!f.attach_new(&f.client().unwrap()).await, "still loaded, but not followed again");
        assert!(f.listed().is_empty());
        let c = calls(&mut seen);
        assert!(c.contains(&"thread/unsubscribe".to_string()) && !c.contains(&"thread/resume".to_string()), "{c:?}");
        // Resumed through Fleetlayer: followed again
        f.give_mcp("t", None, &[]).await.unwrap();
        assert_eq!(f.listed().len(), 1, "followed again");
    }

    fn item(id: &str, text: &str) -> Value {
        json!({"id": id, "input": [{"type": "text", "text": text, "text_elements": []}], "clientUserMessageId": format!("app-{id}")})
    }

    fn calls(seen: &mut mpsc::UnboundedReceiver<Value>) -> Vec<String> {
        let mut out = vec![];
        while let Ok(v) = seen.try_recv() {
            let p = &v["params"];
            let what = p["queuedSubmissionId"]
                .as_str()
                .map(str::to_string)
                .or_else(|| p["input"][0]["text"].as_str().map(str::to_string));
            out.push(format!("{} {}", v["method"].as_str().unwrap(), what.unwrap_or_default()).trim().to_string());
        }
        out
    }

    #[test]
    fn a_queue_item_reads_as_its_words_at_the_time_its_id_tells() {
        let now = jiff::Timestamp::now();
        let q = Queued::from(&item("01a2304a-f225-7483-824f-61aece38e3e0", "hi"), now).unwrap();
        assert_eq!(q.at.as_millisecond(), 0x01a2304af225);
        let mut with_picture = item("x", "look");
        with_picture["input"].as_array_mut().unwrap().push(json!({"type": "localImage", "path": "/p.png"}));
        let q = Queued::from(&with_picture, now).unwrap();
        assert_eq!((q.at, q.message().text.as_str()), (now, "look\n[picture]"));
    }

    #[tokio::test]
    async fn words_whose_steer_got_no_answer_arent_started_again_or_typed() {
        let d = tempfile::tempdir().unwrap();
        let q = Queue { items: vec![], steer: None, start: true, taken: None };
        let (f, mut seen) = queue_daemon(d.path(), q).await;
        calls(&mut seen); // the client's own initialize
        let e = f.say("t", "hello", &[], Some("d1")).await.unwrap_err();
        assert!(matches!(&e, SayError::Unsure(m) if m.starts_with(NO_ANSWER)), "{e:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(calls(&mut seen), ["turn/steer hello"], "no turn/start after it");
        // nothing attached now: the node may type it in
        assert!(matches!(f.say("t", "hello", &[], None).await, Err(SayError::NoChannel(_))));
    }

    #[tokio::test]
    async fn a_message_for_a_thread_waiting_on_an_answer_waits_in_its_queue_never_typed_into_the_question() {
        let d = tempfile::tempdir().unwrap();
        let q = Queue { items: vec![], steer: Some(true), start: true, taken: None };
        let (f, mut seen) = queue_daemon(d.path(), q).await;
        calls(&mut seen); // the client's own initialize
        let asking = ask("item/permissions/requestApproval", json!({"threadId": "t", "reason": "network"}));
        f.threads.lock().unwrap().get_mut("t").unwrap().waiting = Some(asking);
        // the person is told to answer first
        assert!(matches!(f.say("t", "hello", &[], None).await, Err(SayError::Waiting(_))));
        assert!(calls(&mut seen).is_empty());
        // a message another session sent with --queue waits in Codex's own queue
        assert_eq!(f.deliver("t", "from ci", "d1").await.unwrap(), "queued");
        assert_eq!(calls(&mut seen), ["thread/queue/add from ci"]);
    }

    /// A question the agent asked without stopping, as Codex 0.178 sends it (the item from sc-13310's session, in the
    /// app-server's shape).
    fn async_question() -> Value {
        json!({"type": "agentMessage", "id": "call_29a8", "phase": "final_answer", "delivery": "async",
            "text": "Which motion do you mean for the charge itself?\n- Starts slowly\n- Grows faster at first",
            "questions": [{"title": "I'll keep the dot moving continuously. Which motion do you mean for the charge itself?",
                "options": ["Starts slowly, speeds up in the middle, then slows down but keeps growing until it bursts",
                    "Grows faster at first, then keeps growing at a slower pace until it bursts",
                    "The dot stays small and moves around while light gathers around it"]}]})
    }

    /// A question asked without stopping shows as the thread's prompt, with its options and room to type, until the
    /// person answers or writes to the session; another session's message leaves it showing (sc-13310).
    #[tokio::test]
    async fn a_question_asked_without_stopping_shows_until_the_person_answers() {
        let d = tempfile::tempdir().unwrap();
        let q = Queue { items: vec![], steer: Some(true), start: true, taken: None };
        let (f, mut seen) = queue_daemon(d.path(), q).await;
        calls(&mut seen); // the client's own initialize
        let n = |method: &str, params: Value| Incoming::Notification { method: method.into(), params };
        let said = json!({"type": "agentMessage", "id": "m0", "text": "Working on it", "delivery": null});
        assert!(f.take(n("item/completed", json!({"threadId": "t", "item": said}))).is_empty(), "not a question");
        let asked = json!({"threadId": "t", "item": async_question()});
        assert_eq!(f.take(n("item/completed", asked.clone())), [Change::Prompt("t".into())]);
        let p = f.threads.lock().unwrap()["t"].prompt().unwrap();
        assert_eq!((p.id.as_str(), p.kind), ("codex-ask-call_29a8", PromptKind::Question));
        let q = &p.questions[0];
        assert!(q.question.starts_with("I'll keep the dot moving"));
        assert_eq!(q.options.iter().map(|o| o.n).collect::<Vec<_>>(), [1, 2, 3, 4]);
        assert_eq!((q.options[3].label.as_str(), q.other), ("Type something", Some(4)));
        // Messages still go in while it shows: it doesn't stop the agent.
        assert_eq!(f.say("t", "hello", &[], None).await.unwrap(), "steered");
        calls(&mut seen);
        let msg =
            |c: Value| n("item/started", json!({"threadId": "t", "item": {"type": "userMessage", "clientId": c}}));
        assert!(f.take(msg(json!("fleetlayer-d_ci/1"))).is_empty(), "another session's message");
        assert!(f.threads.lock().unwrap()["t"].asked.is_some());
        // Answered from the phone: the option picked goes in as the person's words, and the question goes.
        assert_eq!(f.answer("t", "codex-ask-other", &[]).await, Err(None), "not the question showing");
        let pick = ext::PromptAnswer { pick: Some(2), ..Default::default() };
        f.answer("t", "codex-ask-call_29a8", &[pick]).await.unwrap();
        assert_eq!(
            calls(&mut seen),
            ["turn/steer Grows faster at first, then keeps growing at a slower pace until it bursts"]
        );
        assert!(f.threads.lock().unwrap()["t"].prompt().is_none());
        assert_eq!(f.answer("t", "codex-ask-call_29a8", &[]).await, Err(None), "answered");
        // The person's own words in its place: typed in the TUI, or sent from their phone.
        f.take(n("item/completed", asked.clone()));
        assert_eq!(f.take(msg(Value::Null)), [Change::Prompt("t".into()), Change::Turn("t".into())]);
        f.take(n("item/completed", asked));
        assert_eq!(f.take(msg(json!("fleetlayer-p_nathan/9"))), [Change::Prompt("t".into())]);
        assert!(f.threads.lock().unwrap()["t"].asked.is_none());
    }

    /// Typed words answer it, and several questions answer each under its own (sc-13310).
    #[test]
    fn an_answer_to_a_question_asked_without_stopping_is_the_option_or_the_words() {
        let one = asked_of(&async_question()).unwrap();
        let typed = ext::PromptAnswer { pick: Some(4), text: Some(" Something else ".into()), ..Default::default() };
        assert_eq!(async_answer(&one, std::slice::from_ref(&typed)).unwrap(), "Something else");
        let none = ext::PromptAnswer { pick: Some(4), ..Default::default() };
        assert!(async_answer(&one, &[none]).is_err(), "Type something with nothing typed");
        assert!(async_answer(&one, &[]).is_err());
        let mut two = async_question();
        two["questions"].as_array_mut().unwrap().push(json!({"title": "Which colour?", "options": null}));
        let two = asked_of(&two).unwrap();
        assert_eq!(two.questions[1].options.len(), 1, "only room to type");
        let first = ext::PromptAnswer { pick: Some(1), ..Default::default() };
        let said = async_answer(&two, &[first, typed]).unwrap();
        assert!(said.ends_with("until it bursts\n\nWhich colour?\nSomething else"), "{said}");
    }

    #[tokio::test]
    async fn send_now_steers_each_queued_item_into_the_turn_once_it_is_out_of_the_queue() {
        let d = tempfile::tempdir().unwrap();
        let q = Queue { items: vec![item("a", "one"), item("b", "two")], steer: Some(true), start: true, taken: None };
        let (f, mut seen) = queue_daemon(d.path(), q).await;
        seen.recv().await.unwrap();
        f.send_now("t").await.unwrap();
        assert_eq!(
            calls(&mut seen),
            [
                "thread/queue/list",
                "thread/queue/delete a",
                "turn/steer one",
                "thread/queue/delete b",
                "turn/steer two",
                "thread/queue/list"
            ]
        );
        assert!(f.threads.lock().unwrap()["t"].queued.is_empty());
    }

    /// The turn ends between the delete and the steer: the item starts the next turn with the same words, and what's
    /// left stays queued behind it. Nothing is lost or sent twice.
    #[tokio::test]
    async fn send_now_racing_the_turns_end_starts_the_next_turn_with_the_same_words() {
        let d = tempfile::tempdir().unwrap();
        let q = Queue { items: vec![item("a", "one"), item("b", "two")], steer: Some(false), start: true, taken: None };
        let (f, mut seen) = queue_daemon(d.path(), q).await;
        seen.recv().await.unwrap();
        f.send_now("t").await.unwrap();
        assert_eq!(
            calls(&mut seen),
            ["thread/queue/list", "thread/queue/delete a", "turn/steer one", "turn/start one", "thread/queue/list"]
        );
        let left: Vec<String> = f.threads.lock().unwrap()["t"].queued.iter().map(|q| q.message().text).collect();
        assert_eq!(left, ["two"]);
    }

    /// The daemon started an item itself before the delete reached it: it isn't steered in a second time.
    #[tokio::test]
    async fn an_item_the_daemon_already_started_isnt_sent_again() {
        let d = tempfile::tempdir().unwrap();
        let q = Queue {
            items: vec![item("a", "one"), item("b", "two")],
            steer: Some(true),
            start: true,
            taken: Some("a".into()),
        };
        let (f, mut seen) = queue_daemon(d.path(), q).await;
        seen.recv().await.unwrap();
        f.send_now("t").await.unwrap();
        assert_eq!(
            calls(&mut seen),
            [
                "thread/queue/list",
                "thread/queue/delete a",
                "thread/queue/delete b",
                "turn/steer two",
                "thread/queue/list"
            ]
        );
    }

    /// Neither a steer nor a new turn takes it: it goes back to the head of the queue, ahead of the rest.
    #[tokio::test]
    async fn an_item_nothing_takes_goes_back_to_the_head_of_the_queue() {
        let d = tempfile::tempdir().unwrap();
        let q =
            Queue { items: vec![item("a", "one"), item("b", "two")], steer: Some(false), start: false, taken: None };
        let (f, mut seen) = queue_daemon(d.path(), q).await;
        seen.recv().await.unwrap();
        assert!(f.send_now("t").await.unwrap_err().contains("put back"));
        f.queue_read(&f.client().unwrap(), "t").await;
        let left: Vec<String> = f.threads.lock().unwrap()["t"].queued.iter().map(|q| q.message().text).collect();
        assert_eq!(left, ["one", "two"]);
        let c = calls(&mut seen);
        assert!(
            c.contains(&"thread/queue/add one".to_string()) && c.contains(&"thread/queue/reorder".to_string()),
            "{c:?}"
        );
    }

    /// Lines as Codex 0.172 writes them (cut to the fields read), from a real run with a spawned agent.
    const PARENT: &str = r#"{"timestamp":"2026-12-01T07:05:00.554Z","type":"session_meta","payload":{"session_id":"01a2306b-baa3-71e2-85f1-bcac9487df7f","id":"01a2306b-baa3-71e2-85f1-bcac9487df7f","cwd":"/w","source":"vscode","thread_source":"user"}}
{"timestamp":"2026-12-01T07:05:25.909Z","type":"response_item","payload":{"type":"function_call","name":"spawn_agent","namespace":"multi_agent_v1","arguments":"{\"message\": \"look around\"}","call_id":"call_1"}}
{"timestamp":"2026-12-01T07:05:26.181Z","type":"event_msg","payload":{"type":"item_completed","thread_id":"01a2306b-baa3-71e2-85f1-bcac9487df7f","item":{"type":"CollabAgentToolCall","id":"call_1","tool":"spawn_agent","status":"completed","sender_thread_id":"01a2306b-baa3-71e2-85f1-bcac9487df7f","receiver_thread_ids":["01a2306c-2e9f-7bf1-9261-6c23dd6f2ab7"],"receiver_agents":[{"thread_id":"01a2306c-2e9f-7bf1-9261-6c23dd6f2ab7","agent_nickname":"Sagan"}],"prompt":"look around","agents_states":{"01a2306c-2e9f-7bf1-9261-6c23dd6f2ab7":"pending_init"}}}}
{"timestamp":"2026-12-01T07:05:40.000Z","type":"event_msg","payload":{"type":"item_completed","thread_id":"01a2306b-baa3-71e2-85f1-bcac9487df7f","item":{"type":"CollabAgentToolCall","id":"call_2","tool":"wait_agent","status":"completed","sender_thread_id":"01a2306b-baa3-71e2-85f1-bcac9487df7f","receiver_thread_ids":["01a2306c-2e9f-7bf1-9261-6c23dd6f2ab7"],"prompt":null,"agents_states":{}}}}
"#;
    const CHILD: &str = r#"{"timestamp":"2026-12-01T07:05:26.180Z","type":"session_meta","payload":{"session_id":"01a2306b-baa3-71e2-85f1-bcac9487df7f","id":"01a2306c-2e9f-7bf1-9261-6c23dd6f2ab7","parent_thread_id":"01a2306b-baa3-71e2-85f1-bcac9487df7f","source":{"subagent":{"thread_spawn":{"parent_thread_id":"01a2306b-baa3-71e2-85f1-bcac9487df7f","depth":1,"agent_nickname":"Sagan","agent_role":null}}},"thread_source":"subagent","agent_nickname":"Sagan"}}
{"timestamp":"2026-12-01T07:05:26.200Z","type":"event_msg","payload":{"type":"task_started","turn_id":"u1"}}
{"timestamp":"2026-12-01T07:05:46.300Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"pong: look around"}]}}
"#;

    #[test]
    fn a_rollouts_spawns_name_each_child_once_with_its_task_and_nickname() {
        let d = tempfile::tempdir().unwrap();
        let (parent, child_file) = (d.path().join("p.jsonl"), d.path().join("c.jsonl"));
        std::fs::write(&parent, PARENT).unwrap();
        // A wait on the same child doesn't make a second one.
        assert_eq!(
            spawned(&parent),
            [Spawned {
                id: "01a2306c-2e9f-7bf1-9261-6c23dd6f2ab7".into(),
                nickname: Some("Sagan".into()),
                prompt: Some("look around".into()),
            }]
        );
        std::fs::write(&child_file, CHILD).unwrap();
        let c = child(&child_file).unwrap();
        assert_eq!(
            (c.parent.as_deref(), c.role, c.finished),
            (Some("01a2306b-baa3-71e2-85f1-bcac9487df7f"), None, false)
        );
        // Its turn ended: finished.
        let done = r#"{"timestamp":"2026-12-01T07:05:46.400Z","type":"event_msg","payload":{"type":"task_complete","turn_id":"u1"}}"#;
        std::fs::write(&child_file, format!("{CHILD}{done}\n")).unwrap();
        assert!(child(&child_file).unwrap().finished);
        // A thread of its own has no parent.
        assert_eq!(parent_of(&parent), None);
        assert_eq!(parent_of(&child_file).as_deref(), Some("01a2306b-baa3-71e2-85f1-bcac9487df7f"));
    }

    #[test]
    fn a_subagents_thread_isnt_a_session_and_its_approval_shows_on_its_parent() {
        let f = Follower::default();
        let thread = |parent: Option<&str>| Thread {
            cwd: None,
            name: None,
            path: None,
            model: None,
            tokens: None,
            status: Status::Working,
            turn_id: None,
            waiting: None,
            asked: None,
            turn: None,
            queued: vec![],
            parent: parent.map(str::to_string),
            last: std::time::Instant::now(),
            idle_since: None,
        };
        f.threads.lock().unwrap().insert("p".into(), thread(None));
        f.threads.lock().unwrap().insert("c".into(), thread(Some("p")));
        assert_eq!(f.listed().iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), ["p"]);
        let ask = Incoming::Request {
            id: json!(7),
            method: "item/commandExecution/requestApproval".into(),
            params: json!({"threadId": "c", "turnId": "u", "itemId": "i", "command": "touch x"}),
        };
        assert_eq!(f.take(ask), [Change::Prompt("p".into())]);
        assert!(f.threads.lock().unwrap()["p"].waiting.is_some());
        let resolved = Incoming::Notification {
            method: "serverRequest/resolved".into(),
            params: json!({"threadId": "c", "requestId": 7}),
        };
        assert_eq!(f.take(resolved), [Change::Prompt("p".into())]);
        assert!(f.threads.lock().unwrap()["p"].waiting.is_none());
    }

    /// The daemon going away is noticed at once, not on the next send, so the plugin starts or finds a new one
    /// instead of waiting on a dead connection.
    #[tokio::test]
    async fn a_daemon_that_goes_away_is_noticed_without_sending() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("app-server-control.sock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let (mut sink, mut source) = ws.split();
            let Some(Ok(Message::Text(t))) = source.next().await else { return };
            let v: Value = serde_json::from_str(&t).unwrap();
            sink.send(Message::text(json!({"id": v["id"], "result": {}}).to_string())).await.unwrap();
            // Then it stops.
        });
        let (client, _incoming) = Client::connect(&path, "0.0.0").await.unwrap();
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while !client.is_closed() && std::time::Instant::now() < end {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(client.is_closed());
        let started = std::time::Instant::now();
        assert!(client.call("thread/loaded/list", json!({})).await.is_err());
        assert!(started.elapsed() < Duration::from_secs(1), "refused at once, not after the 15-second wait");
    }

    #[test]
    fn a_daemon_of_another_user_is_never_reached() {
        let d = tempfile::tempdir().unwrap();
        let mine = d.path().join("s");
        std::fs::write(&mine, "").unwrap();
        assert!(ours(&mine).is_ok());
        // /etc/passwd belongs to root, not to whoever runs the tests (unless that's root).
        if nix::unistd::Uid::current().is_root() {
            return;
        }
        let theirs = d.path().join("link");
        std::os::unix::fs::symlink("/etc/passwd", &theirs).unwrap();
        assert!(ours(&theirs).unwrap_err().contains("another user"));
    }

    #[test]
    fn a_turns_input_is_the_words_then_each_picture() {
        let v = input("look", &["/inbox/a.png".into()]);
        assert_eq!(v[0], json!({"type": "text", "text": "look", "text_elements": []}));
        assert_eq!(v[1], json!({"type": "localImage", "path": "/inbox/a.png"}));
    }

    fn ask(method: &str, params: Value) -> Waiting {
        let id = json!(7);
        let prompt = prompt_of(&id, method, &params).unwrap();
        Waiting { request: id, method: method.into(), params, prompt }
    }

    fn pick(n: u32) -> ext::PromptAnswer {
        ext::PromptAnswer { pick: Some(n), picks: vec![], text: None }
    }

    #[test]
    fn a_command_approval_shows_its_command_and_the_choices_the_tui_always_has() {
        let w = ask(
            "item/commandExecution/requestApproval",
            json!({"threadId": "t", "command": "rm -rf build", "reason": "clean"}),
        );
        assert_eq!((w.prompt.kind, w.prompt.id.as_str()), (PromptKind::Permission, "codex-7"));
        assert_eq!(w.prompt.tool.as_ref().unwrap().input["command"], "rm -rf build");
        assert_eq!(w.prompt.options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(), APPROVE);
        assert_eq!(decision(&w, &[pick(1)]).unwrap(), json!({"decision": "accept"}));
        assert_eq!(decision(&w, &[pick(2)]).unwrap(), json!({"decision": "decline"}));
        assert!(decision(&w, &[pick(3)]).is_err(), "never a wrong answer");
    }

    #[test]
    fn a_question_takes_its_options_and_text_where_codex_offers_it() {
        let w = ask(
            "item/tool/requestUserInput",
            json!({"threadId": "t", "questions": [
            {"id": "colour", "header": "Colour", "question": "Which?", "options": [{"label": "Red", "description": ""}, {"label": "Blue", "description": "b"}]},
            {"id": "name", "header": "", "question": "Its name?", "isOther": true}]}),
        );
        let q = &w.prompt.questions;
        assert_eq!((q[0].options.len(), q[0].other, q[1].other), (2, None, Some(1)));
        let text = ext::PromptAnswer { pick: None, picks: vec![], text: Some("Rex".into()) };
        assert_eq!(
            decision(&w, &[pick(2), text.clone()]).unwrap(),
            json!({"answers": {"colour": {"answers": ["Blue"]}, "name": {"answers": ["Rex"]}}})
        );
        assert!(decision(&w, &[text.clone(), text]).is_err(), "no text where it isn't offered");
        assert!(decision(&w, &[pick(2)]).is_err(), "one answer per question");
    }

    #[test]
    fn node_yamls_flags_set_the_threads_approvals_and_sandbox() {
        let modes_of = |args: &[&str]| {
            let mut p = json!({"cwd": "/w"});
            modes(&mut p, &args.iter().map(|a| a.to_string()).collect::<Vec<_>>());
            p
        };
        let bypass = modes_of(&["--dangerously-bypass-approvals-and-sandbox"]);
        assert_eq!((&bypass["approvalPolicy"], &bypass["sandbox"]), (&json!("never"), &json!("danger-full-access")));
        assert_eq!(modes_of(&["--yolo"])["approvalPolicy"], "never");
        let set = modes_of(&["-a", "on-request", "--sandbox=workspace-write", "--search"]);
        assert_eq!((&set["approvalPolicy"], &set["sandbox"]), (&json!("on-request"), &json!("workspace-write")));
        let none = modes_of(&["--search"]);
        assert!(none.get("approvalPolicy").is_none() && none.get("sandbox").is_none(), "Codex's config decides");
    }

    #[test]
    fn requests_that_arent_for_the_person_are_never_shown() {
        assert!(prompt_of(&json!(1), "account/chatgptAuthTokens/refresh", &json!({})).is_none());
        assert!(prompt_of(&json!(1), "item/tool/call", &json!({})).is_none());
        let p = ask("item/permissions/requestApproval", json!({"threadId": "t", "reason": "network"}));
        assert!(p.prompt.options.is_empty() && decision(&p, &[pick(1)]).is_err(), "shown, answered in Codex");
    }

    #[test]
    fn a_threads_status_turn_and_prompt_follow_the_daemon() {
        let f = Follower::default();
        let t = Thread {
            cwd: None,
            name: None,
            path: None,
            model: None,
            tokens: None,
            status: Status::Idle,
            turn_id: None,
            waiting: None,
            asked: None,
            turn: None,
            queued: vec![],
            parent: None,
            last: std::time::Instant::now(),
            idle_since: None,
        };
        f.threads.lock().unwrap().insert("t".into(), t);
        let n = |method: &str, params: Value| Incoming::Notification { method: method.into(), params };
        assert_eq!(
            f.take(n(
                "thread/status/changed",
                json!({"threadId": "t", "status": {"type": "active", "activeFlags": []}})
            )),
            [Change::Sessions]
        );
        f.take(n("turn/started", json!({"threadId": "t", "turn": {"id": "u1"}})));
        assert_eq!(f.threads.lock().unwrap()["t"].turn_id.as_deref(), Some("u1"));
        // The person typed in the TUI: their turn. One of ours: not.
        assert_eq!(
            f.take(n("item/started", json!({"threadId": "t", "item": {"type": "userMessage", "clientId": null}}))),
            [Change::Turn("t".into())]
        );
        assert!(
            f.take(n(
                "item/started",
                json!({"threadId": "t", "item": {"type": "userMessage", "clientId": "fleetlayer-m1"}})
            ))
            .is_empty()
        );
        let req = Incoming::Request {
            id: json!(3),
            method: "item/commandExecution/requestApproval".into(),
            params: json!({"threadId": "t", "command": "ls"}),
        };
        assert_eq!(f.take(req), [Change::Prompt("t".into())]);
        // Answered elsewhere first (the TUI): the prompt goes.
        assert!(
            f.take(n("serverRequest/resolved", json!({"threadId": "t", "requestId": 4}))).is_empty(),
            "another request"
        );
        assert_eq!(
            f.take(n("serverRequest/resolved", json!({"threadId": "t", "requestId": 3}))),
            [Change::Prompt("t".into())]
        );
        assert!(f.threads.lock().unwrap()["t"].waiting.is_none());
        f.take(n("turn/completed", json!({"threadId": "t", "turn": {"id": "u1"}})));
        assert!(f.threads.lock().unwrap()["t"].turn_id.is_none());
    }

    /// A thread idle for a moment between two turns of one chain of work still reads as working; one that stays idle
    /// reads idle once it has settled (sc-13257: its parent was told it was done after its first line).
    #[test]
    fn a_thread_is_idle_only_once_it_stays_idle() {
        let f = Follower::default();
        let t = Thread {
            cwd: None,
            name: None,
            path: None,
            model: None,
            tokens: None,
            status: Status::Working,
            turn_id: None,
            waiting: None,
            asked: None,
            turn: None,
            queued: vec![],
            parent: None,
            last: std::time::Instant::now(),
            idle_since: None,
        };
        f.threads.lock().unwrap().insert("t".into(), t);
        let status = |kind: &str| Incoming::Notification {
            method: "thread/status/changed".into(),
            params: json!({"threadId": "t", "status": {"type": kind, "activeFlags": []}}),
        };
        let shown = || f.listed()[0].1.status;
        assert!(f.take(status("idle")).is_empty(), "not reported yet");
        assert_eq!(shown(), Status::Working);
        assert!(f.take(status("active")).is_empty(), "the next turn of the chain: nothing changed for anyone");
        assert_eq!(shown(), Status::Working);
        assert!(!f.settled());
        f.take(status("idle"));
        assert!(!f.settled(), "not settled yet");
        f.threads.lock().unwrap().get_mut("t").unwrap().idle_since =
            std::time::Instant::now().checked_sub(SETTLE + Duration::from_millis(1));
        assert!(f.settled(), "stayed idle: reported");
        assert_eq!(shown(), Status::Idle);
        assert!(!f.settled(), "once");
        assert_eq!(f.take(status("active")), [Change::Sessions], "working again after a real idle");
    }
}
