//! `fleetlayer-inbox` as a node's plugin: the harness for agents that read their own messages. Each session the
//! config names is listed as running on this node; what's delivered to it (messages, events, a person's words) goes
//! into its queue (`queue.rs`) and its transcript, and the agent reads the queue through the node
//! (`_fleetlayer.dev/harness/inbox`, which `fleetlayer inbox --follow` asks with a wait).
//!
//! Config (`plugins:` in node.yaml):
//!
//! ```yaml
//! - name: inbox
//!   command: fleetlayer-inbox
//!   config:
//!     sessions:
//!       - { id: 6f1c…, tab: kiwi, cwd: /home/kiwi, harness: muse }
//! ```
//!
//! An agent counts as reading its inbox while a read waits, and for [`FOLLOWER_GONE`] after its last one. Past that
//! the session's status is `unknown` and deliveries are refused, so a sender hears at once that nobody is reading,
//! as for any session that isn't running.

use std::collections::BTreeMap;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use fleetlayer_plugin::{Handler, Peer, answer, params};
use fleetlayer_protocol::acp::{
    self, Capabilities, Implementation, InitializeRequest, InitializeResponse, ListSessionsResponse, SessionInfo,
};
use fleetlayer_protocol::ext::{
    self, Deliver, Delivered, HarnessRole, InboxItem, InboxPage, InboxReport, InboxRequest, NodeMeta, PluginMeta,
    Roles, SessionMeta, Status, Via, meta_key,
};
use fleetlayer_protocol::rpc::RpcError;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::queue::Queue;

/// How long after its last read an agent still counts as reading its inbox: long enough for its follower to restart.
pub const FOLLOWER_GONE: Duration = Duration::from_secs(600);
/// The longest a read waits for something new.
const MAX_WAIT: u64 = 25;
/// The transcript's format, which the node's readers take (Claude Code's shape).
const FORMAT: &str = "fleetlayer-jsonl";

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    sessions: Vec<SessionConfig>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct SessionConfig {
    /// The session's ID: what the agent sets `FLEETLAYER_SESSION_ID` to.
    id: String,
    tab: String,
    cwd: String,
    /// The agent's name as a harness (`muse`).
    harness: String,
}

/// One session's state.
struct Live {
    config: SessionConfig,
    queue: Queue,
    transcript: PathBuf,
    status: Status,
    status_at: jiff::Timestamp,
    /// The last time a read ended, or the plugin's start.
    read_at: Instant,
    /// Reads waiting now.
    waiting: usize,
    /// Whether the node was last told it's being read.
    shown_reading: bool,
    new: Arc<Notify>,
}

impl Live {
    fn reading(&self) -> bool {
        self.waiting > 0 || self.read_at.elapsed() < FOLLOWER_GONE
    }

    fn info(&self) -> SessionInfo {
        let reading = self.reading();
        let c = &self.config;
        let meta = SessionMeta {
            harness: Some(c.harness.clone()),
            tab: Some(c.tab.clone()),
            status: Some(if reading { self.status } else { Status::Unknown }),
            status_changed_at: Some(self.status_at),
            running: Some(true),
            deliverable: Some(reading),
            capabilities: Some(capabilities()),
            ..Default::default()
        };
        SessionInfo {
            session_id: c.id.clone(),
            cwd: Some(c.cwd.clone()),
            title: Some(c.tab.clone()),
            updated_at: None,
            meta: Some(ext::meta_with(meta_key::SESSION, &meta)),
        }
    }

    /// One transcript line, in the shape the node's readers take.
    fn record(&self, role: &str, text: &str) {
        let line = json!({"type": role, "sessionId": self.config.id, "timestamp": jiff::Timestamp::now().to_string(),
                          "message": {"role": role, "content": [{"type": "text", "text": text}]}});
        if let Err(e) = append(&self.transcript, &line.to_string()) {
            tracing::warn!(session = %self.config.id, "writing the transcript: {e}");
        }
    }

    fn take(&mut self, item: InboxItem) -> u64 {
        self.record("user", &item.text);
        let n = self.queue.push(item);
        self.new.notify_waiters();
        n
    }
}

fn append(path: &Path, line: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(path)?;
    writeln!(f, "{line}")
}

fn capabilities() -> ext::SessionCapabilities {
    ext::SessionCapabilities {
        say: Some(ext::SayCapabilities {
            while_working: ext::WhileWorking::Queue,
            multiline: true,
            pictures: None,
            files: None,
        }),
        transcript: true,
        ..Default::default()
    }
}

#[derive(Default)]
pub struct Plugin {
    sessions: OnceLock<BTreeMap<String, Mutex<Live>>>,
    node: Mutex<Option<Peer>>,
}

impl Plugin {
    fn session(&self, id: &str) -> Result<&Mutex<Live>, RpcError> {
        self.sessions
            .get()
            .and_then(|s| s.get(id))
            .ok_or_else(|| RpcError::new(fleetlayer_protocol::rpc::code::UNKNOWN_SESSION, format!("no session {id} here")))
    }

    fn changed(&self) {
        if let Some(node) = self.node.lock().expect("node").clone() {
            node.notify(ext::method::SESSIONS_CHANGED, &json!({}));
        }
    }

    /// Tell the node when a session's reader comes or goes.
    fn check_readers(&self) {
        let mut changed = false;
        for live in self.sessions.get().into_iter().flat_map(BTreeMap::values) {
            let mut l = live.lock().expect("live");
            let reading = l.reading();
            if reading != l.shown_reading {
                l.shown_reading = reading;
                changed = true;
                tracing::info!(session = %l.config.id, reading, "the agent's reader came or went");
            }
        }
        if changed {
            self.changed();
        }
    }

    fn put(&self, id: &str, item: InboxItem) -> Result<u64, RpcError> {
        let mut l = self.session(id)?.lock().expect("live");
        if !l.reading() {
            return Err(RpcError::refused(format!(
                "{} isn't reading its messages: nothing has read its inbox (fleetlayer inbox --follow) for {} minutes",
                l.config.tab,
                FOLLOWER_GONE.as_secs() / 60
            )));
        }
        Ok(l.take(item))
    }

    async fn read(&self, r: InboxRequest) -> Result<InboxPage, RpcError> {
        let wait = Duration::from_secs(r.wait.min(MAX_WAIT));
        let live = self.session(&r.session_id)?;
        let new = {
            let mut l = live.lock().expect("live");
            let (items, next, missed) = l.queue.page(r.after);
            if !items.is_empty() || wait.is_zero() {
                l.read_at = Instant::now();
                return Ok(InboxPage { items, next, missed });
            }
            l.waiting += 1;
            l.new.clone()
        };
        let notified = new.notified();
        tokio::pin!(notified);
        // Registered before looking again, so nothing put in between is missed.
        notified.as_mut().enable();
        let again = live.lock().expect("live").queue.page(r.after);
        if again.0.is_empty() {
            self.check_readers();
            let _ = tokio::time::timeout(wait, notified).await;
        }
        let mut l = live.lock().expect("live");
        l.waiting -= 1;
        l.read_at = Instant::now();
        let (items, next, missed) = l.queue.page(r.after);
        Ok(InboxPage { items, next, missed })
    }
}

/// Check every 30 seconds whether a session's reader went away.
async fn watch_readers(plugin: Arc<Plugin>, node: Peer) {
    while !node.is_closed() {
        tokio::time::sleep(Duration::from_secs(30)).await;
        plugin.check_readers();
    }
}

fn load(home: &Path, config: Config) -> Result<BTreeMap<String, Mutex<Live>>, String> {
    let dir = home.join("inbox");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(|e| format!("making {}: {e}", dir.display()))?;
    let mut sessions = BTreeMap::new();
    for c in config.sessions {
        let id = c.id.trim();
        if id.is_empty() || id.contains(['/', '\\']) || id.starts_with('.') || id.starts_with('@') {
            return Err(format!("sessions: {:?} isn't a session ID (use a UUID: uuidgen)", c.id));
        }
        if c.tab.trim().is_empty() || c.harness.trim().is_empty() {
            return Err(format!("sessions: {id} needs a tab and a harness"));
        }
        let live = Live {
            queue: Queue::load(&dir.join(format!("{id}.jsonl"))),
            transcript: dir.join(format!("{id}.transcript.jsonl")),
            status: Status::Idle,
            status_at: jiff::Timestamp::now(),
            read_at: Instant::now(),
            waiting: 0,
            shown_reading: true,
            new: Arc::new(Notify::new()),
            config: c.clone(),
        };
        if sessions.insert(id.to_string(), Mutex::new(live)).is_some() {
            return Err(format!("sessions: {id} is named twice"));
        }
    }
    Ok(sessions)
}

pub struct Shared(pub Arc<Plugin>);

#[async_trait]
impl Handler for Shared {
    async fn request(&self, peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
        let plugin = &self.0;
        match method {
            acp::method::INITIALIZE => {
                let req: InitializeRequest = params(p)?;
                let node: NodeMeta = ext::get_meta(req.client_capabilities.meta.as_ref(), meta_key::NODE)
                    .map_err(RpcError::invalid_params)?
                    .ok_or_else(|| RpcError::refused("fleetlayer-inbox runs under a Fleetlayer node"))?;
                let config: Config = if node.config.is_null() {
                    Config::default()
                } else {
                    serde_json::from_value(node.config).map_err(|e| RpcError::invalid_params(format!("config: {e}")))?
                };
                let sessions = load(Path::new(&node.home), config).map_err(RpcError::invalid_params)?;
                let mut harnesses: Vec<String> =
                    sessions.values().map(|l| l.lock().expect("live").config.harness.clone()).collect();
                harnesses.sort();
                harnesses.dedup();
                if plugin.sessions.set(sessions).is_ok() {
                    *plugin.node.lock().expect("node") = Some(peer.clone());
                    tokio::spawn(watch_readers(plugin.clone(), peer.clone()));
                }
                let meta = PluginMeta::new(Roles {
                    harness: Some(HarnessRole {
                        harnesses,
                        deliver: true,
                        transcripts: true,
                        list: true,
                        say: true,
                        inbox: true,
                        capabilities: Some(capabilities()),
                        ..Default::default()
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
                        name: "fleetlayer-inbox".into(),
                        title: Some("Agents that read their own messages".into()),
                        version: env!("CARGO_PKG_VERSION").into(),
                    }),
                    auth_methods: vec![],
                })
            }
            ext::method::PING => Ok(json!({})),
            acp::method::SESSION_LIST => {
                let sessions =
                    plugin.sessions.get().into_iter().flat_map(BTreeMap::values).map(|l| l.lock().expect("live").info());
                answer(&ListSessionsResponse { sessions: sessions.collect(), next_cursor: None })
            }
            ext::method::SESSION_DELIVER => {
                let d: Deliver = params(p)?;
                let kind = serde_json::to_value(d.kind).ok().and_then(|k| k.as_str().map(str::to_string));
                let n = plugin.put(
                    &d.session_id,
                    InboxItem {
                        n: 0,
                        at: jiff::Timestamp::now(),
                        kind: kind.unwrap_or_else(|| "event".into()),
                        subkind: d.subkind,
                        from: Some(d.from),
                        text: d.text,
                        body: d.body,
                        untrusted: d.untrusted,
                        id: Some(d.delivery_id),
                    },
                )?;
                tracing::info!(session = %d.session_id, n, "queued a delivery");
                answer(&Delivered { via: Via::HarnessChannel })
            }
            ext::method::HARNESS_SAY => {
                let r: ext::HarnessSay = params(p)?;
                if !r.images.is_empty() {
                    return Err(RpcError::refused("this session doesn't take pictures"));
                }
                let n = plugin.put(
                    &r.session_id,
                    InboxItem {
                        n: 0,
                        at: jiff::Timestamp::now(),
                        kind: "say".into(),
                        subkind: None,
                        from: None,
                        text: r.text,
                        body: None,
                        untrusted: false,
                        id: r.message_id,
                    },
                )?;
                tracing::info!(session = %r.session_id, n, "queued a person's words");
                answer(&ext::HarnessSaid { done: "said".into() })
            }
            ext::method::HARNESS_INBOX => answer(&plugin.read(params(p)?).await?),
            ext::method::HARNESS_REPORT => {
                let r: InboxReport = params(p)?;
                {
                    let mut l = plugin.session(&r.session_id)?.lock().expect("live");
                    if let Some(note) = r.note.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
                        l.record("assistant", note);
                    }
                    if l.status != r.status {
                        l.status = r.status;
                        l.status_at = jiff::Timestamp::now();
                    }
                    l.read_at = Instant::now();
                }
                plugin.changed();
                Ok(json!({}))
            }
            ext::method::HARNESS_TRANSCRIPT => {
                if p.get("agentId").is_some_and(|a| !a.is_null()) {
                    return Err(RpcError::new(
                        fleetlayer_protocol::rpc::code::UNKNOWN_SESSION,
                        "these sessions have no subagent transcripts",
                    ));
                }
                let id = p["sessionId"].as_str().ok_or_else(|| RpcError::invalid_params("sessionId"))?;
                let path = plugin.session(id)?.lock().expect("live").transcript.clone();
                answer(&json!({"path": path, "format": FORMAT}))
            }
            ext::method::HARNESS_TRANSCRIPTS => {
                let transcripts: Vec<ext::TranscriptFile> = plugin
                    .sessions
                    .get()
                    .into_iter()
                    .flat_map(BTreeMap::values)
                    .map(|l| {
                        let l = l.lock().expect("live");
                        ext::TranscriptFile {
                            session_id: l.config.id.clone(),
                            agent_id: None,
                            path: l.transcript.to_string_lossy().into_owned(),
                            format: FORMAT.into(),
                        }
                    })
                    .collect();
                Ok(json!({"transcripts": transcripts}))
            }
            _ => Err(RpcError::method_not_found(method)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin(dir: &Path) -> Plugin {
        let config: Config = serde_json::from_value(
            json!({"sessions": [{"id": "s1", "tab": "kiwi", "cwd": "/home/kiwi", "harness": "muse"}]}),
        )
        .unwrap();
        let p = Plugin::default();
        assert!(p.sessions.set(load(dir, config).unwrap()).is_ok());
        p
    }

    fn message(text: &str) -> InboxItem {
        InboxItem {
            n: 0,
            at: jiff::Timestamp::now(),
            kind: "message".into(),
            subkind: None,
            from: None,
            text: text.into(),
            body: None,
            untrusted: false,
            id: None,
        }
    }

    #[tokio::test]
    async fn a_waiting_read_wakes_when_something_arrives() {
        let dir = tempfile::tempdir().unwrap();
        let p = Arc::new(plugin(dir.path()));
        let reader = {
            let p = p.clone();
            tokio::spawn(async move { p.read(InboxRequest { session_id: "s1".into(), after: Some(0), wait: 20 }).await })
        };
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(p.session("s1").unwrap().lock().unwrap().waiting, 1);
        p.put("s1", message("hello")).unwrap();
        let page = tokio::time::timeout(Duration::from_secs(5), reader).await.unwrap().unwrap().unwrap();
        assert_eq!((page.items.len(), page.items[0].text.as_str(), page.next), (1, "hello", 1));
        let t = std::fs::read_to_string(dir.path().join("inbox/s1.transcript.jsonl")).unwrap();
        assert!(t.contains("\"role\":\"user\"") && t.contains("hello"));
    }

    #[tokio::test]
    async fn nobody_reading_refuses_deliveries_and_shows_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let p = plugin(dir.path());
        p.session("s1").unwrap().lock().unwrap().read_at = Instant::now() - FOLLOWER_GONE;
        let e = p.put("s1", message("hello")).unwrap_err();
        assert!(e.message.contains("isn't reading its messages"), "{}", e.message);
        let info = p.session("s1").unwrap().lock().unwrap().info();
        let meta: SessionMeta = ext::get_meta(info.meta.as_ref(), meta_key::SESSION).unwrap().unwrap();
        assert_eq!((meta.status, meta.deliverable, meta.running), (Some(Status::Unknown), Some(false), Some(true)));
        p.read(InboxRequest { session_id: "s1".into(), after: None, wait: 0 }).await.unwrap();
        assert!(p.put("s1", message("hello")).is_ok(), "a read counts as reading again");
    }

    #[test]
    fn config_needs_a_usable_id_tab_and_harness() {
        let dir = tempfile::tempdir().unwrap();
        let bad = |s: Value| load(dir.path(), serde_json::from_value(json!({"sessions": [s]})).unwrap()).is_err();
        assert!(bad(json!({"id": "../x", "tab": "k", "cwd": "/", "harness": "muse"})));
        assert!(bad(json!({"id": "@1", "tab": "k", "cwd": "/", "harness": "muse"})));
        assert!(bad(json!({"id": "x", "tab": " ", "cwd": "/", "harness": "muse"})));
        assert!(serde_json::from_value::<Config>(json!({"sessions": [{"id": "x", "tab": "k", "cwd": "/",
            "harness": "muse", "typo": 1}]}))
        .is_err());
    }
}
