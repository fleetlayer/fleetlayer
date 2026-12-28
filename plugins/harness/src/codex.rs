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
#[path = "codex_tests.rs"]
mod tests;
