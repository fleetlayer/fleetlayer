//! `fleetlayer-acp` as a node's plugin: the harness for every ACP agent the node's config names, whose sessions run
//! in the host (`host.rs`), with no terminal. It speaks for the node toward the host: lists the host's sessions,
//! starts and resumes them, and passes on what's said, answered, stopped and sent now. The node has already decided
//! each one (who may say, answer, stop) before it gets here.
//!
//! Config (`plugins:` in node.yaml):
//!
//! ```yaml
//! - name: acp
//!   command: fleetlayer-acp
//!   config:
//!     agents:
//!       gemini-acp: { program: gemini, args: [--experimental-acp] }
//!       codex-acp: { program: codex-acp, mode: read-only }
//! ```
//!
//! Each agent's name is a harness sessions start with (`fleetlayer session start --harness gemini-acp`). Its `mode`,
//! when set, is the session mode the agent offers that every session of it starts in; otherwise the agent's own.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use fleetlayer_plugin::{Handler, Peer, answer, params};
use fleetlayer_protocol::acp::{
    self, Capabilities, Implementation, InitializeRequest, InitializeResponse, ListSessionsResponse, SessionInfo,
};
use fleetlayer_protocol::ext::{
    self, BlockedPrompt, Deliver, Delivered, HarnessRole, NodeMeta, PluginMeta, PluginStatusReport, PromptKind,
    PromptOption, PromptTool, QueuedMessage, Roles, SessionMeta, Status, Via, meta_key,
};
use fleetlayer_protocol::rpc::{RpcError, code};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::wire::{self, AgentSpec, HostInfo, SessionView, State, method};

/// How long the host may wait to move to a new binary before the node says so.
const UPGRADE_PATIENCE: jiff::SignedDuration = jiff::SignedDuration::from_hours(24);

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    agents: BTreeMap<String, AgentConfig>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentConfig {
    program: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    mode: Option<String>,
}

struct Settings {
    home: PathBuf,
    agents: BTreeMap<String, AgentConfig>,
}

#[derive(Default)]
pub struct Plugin {
    settings: OnceLock<Settings>,
    node: Mutex<Option<Peer>>,
    host: Mutex<Option<Peer>>,
    info: Mutex<Option<HostInfo>>,
    /// The sessions listed live last time, to tell the node which ended.
    live: Mutex<HashSet<String>>,
}

impl Plugin {
    fn s(&self) -> Result<&Settings, RpcError> {
        self.settings.get().ok_or_else(|| RpcError::refused("not initialized"))
    }

    fn host(&self) -> Result<Peer, RpcError> {
        self.host.lock().expect("host").clone().filter(|p| !p.is_closed()).ok_or_else(|| {
            RpcError::new(
                code::NO_CHANNEL,
                "Fleetlayer's agent host isn't running (fleetlayer-acp serve): `fleetlayer-node install` sets it up as a \
                 service",
            )
        })
    }

    async fn call<T: serde::de::DeserializeOwned>(&self, m: &str, p: &Value) -> Result<T, RpcError> {
        self.host()?.request_within(m, p, Duration::from_secs(30)).await
    }

    async fn views(&self) -> Result<Vec<SessionView>, RpcError> {
        let v: Value = self.call(method::LIST, &json!({})).await?;
        serde_json::from_value(v["sessions"].clone()).map_err(RpcError::internal)
    }

    async fn view(&self, id: &str) -> Result<SessionView, RpcError> {
        self.views()
            .await?
            .into_iter()
            .find(|v| v.session_id == id)
            .ok_or_else(|| RpcError::new(code::UNKNOWN_SESSION, format!("no ACP session {id} here")))
    }

    fn spec(&self, name: &str) -> Result<AgentSpec, RpcError> {
        let a = self.s()?.agents.get(name).ok_or_else(|| RpcError::method_not_found("harness/create"))?;
        Ok(AgentSpec {
            name: name.into(),
            program: a.program.clone(),
            args: a.args.clone(),
            env: a.env.clone(),
            mode: a.mode.clone(),
        })
    }

    /// The host's sessions changed: tell the node, and which ended.
    async fn relist(&self) {
        let Some(node) = self.node.lock().expect("node").clone() else { return };
        if let Ok(views) = self.views().await {
            let now: HashSet<String> =
                views.iter().filter(|v| v.state != State::Ended).map(|v| v.session_id.clone()).collect();
            let ended: Vec<String> = self.live.lock().expect("live").difference(&now).cloned().collect();
            for id in ended {
                let status = Some(Status::Idle);
                node.notify(
                    ext::method::SESSION_ENDED,
                    &ext::SessionEnded {
                        session_id: id,
                        at: jiff::Timestamp::now(),
                        how: ext::How::AgentExited { final_status: status, terminal_closed: true },
                    },
                );
            }
            *self.live.lock().expect("live") = now;
        }
        node.notify(ext::method::SESSIONS_CHANGED, &json!({}));
    }

    fn report(&self) {
        let Some(node) = self.node.lock().expect("node").clone() else { return };
        let info = self.info.lock().expect("info").clone();
        let connected = self.host().is_ok();
        let problem = match (&info, connected) {
            (_, false) => Some(
                "Fleetlayer's agent host isn't running, so ACP sessions can't start or be reached: `fleetlayer-node \
                 install` sets it up as a service"
                    .to_string(),
            ),
            (Some(i), true) => {
                let waited =
                    i.upgrade_waiting_since.filter(|t| jiff::Timestamp::now().duration_since(*t) > UPGRADE_PATIENCE);
                match (waited, &i.last_start) {
                    (Some(since), _) => Some(format!(
                        "Fleetlayer's agent host still runs version {}, and this node runs {}: it moves over once no \
                         turn runs and no prompt waits, and has waited since {since}. Restart it when that suits you \
                         (systemctl --user restart fleetlayer-acp, or launchctl kickstart -k on a Mac)",
                        i.version,
                        env!("CARGO_PKG_VERSION")
                    )),
                    (None, Some(last)) if i.alive == 0 => {
                        last.error.as_ref().map(|e| format!("Fleetlayer's agent host couldn't start an agent: {e}"))
                    }
                    _ => None,
                }
            }
            (None, true) => None,
        };
        let detail = match &info {
            Some(i) => json!({"hostVersion": i.version, "alive": i.alive, "lastStart": i.last_start,
                              "upgradeWaitingSince": i.upgrade_waiting_since, "hostStartedAt": i.started_at}),
            None => json!({"connected": false}),
        };
        node.notify(ext::method::PLUGIN_STATUS, &PluginStatusReport { problem, detail });
    }
}

/// What the host sends: its sessions changed.
struct FromHost(Arc<Plugin>);

#[async_trait]
impl Handler for FromHost {
    async fn request(&self, _peer: &Peer, method: &str, _p: Value) -> Result<Value, RpcError> {
        Err(RpcError::method_not_found(method))
    }

    async fn notification(&self, _peer: &Peer, method: &str, _p: Value) {
        if method == method::CHANGED {
            let plugin = self.0.clone();
            tokio::spawn(async move { plugin.relist().await });
        }
    }
}

/// Stay connected to the host, and report how it is every 30 seconds.
async fn keep_connected(plugin: Arc<Plugin>, node: Peer) {
    let Ok(home) = plugin.s().map(|s| s.home.clone()) else { return };
    let socket = wire::socket_path(&home);
    let mut last_report = std::time::Instant::now() - Duration::from_secs(60);
    while !node.is_closed() {
        if plugin.host().is_err()
            && let Ok(stream) = tokio::net::UnixStream::connect(&socket).await
        {
            let (r, w) = stream.into_split();
            let (peer, _) = fleetlayer_plugin::connect(r, w, Arc::new(FromHost(plugin.clone())));
            match peer.request_within::<_, HostInfo>(method::HELLO, &json!({}), Duration::from_secs(10)).await {
                Ok(info) => {
                    tracing::info!(version = %info.version, alive = info.alive, "connected to the agent host");
                    *plugin.info.lock().expect("info") = Some(info);
                    *plugin.host.lock().expect("host") = Some(peer);
                    plugin.relist().await;
                    plugin.report();
                }
                Err(e) => tracing::warn!("the agent host didn't answer: {}", e.message),
            }
        }
        if last_report.elapsed() >= Duration::from_secs(30) {
            if let Ok(h) = plugin.host()
                && let Ok(info) =
                    h.request_within::<_, HostInfo>(method::HELLO, &json!({}), Duration::from_secs(10)).await
            {
                *plugin.info.lock().expect("info") = Some(info);
            }
            plugin.report();
            last_report = std::time::Instant::now();
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

/// ACP's kind of tool call, in the node's words.
fn tool_kind(kind: Option<&str>) -> Option<String> {
    Some(
        match kind? {
            "execute" => "shell",
            "edit" | "delete" | "move" => "edit",
            "read" => "read",
            "search" => "search",
            "fetch" => "web",
            _ => "other",
        }
        .to_string(),
    )
}

/// A permission request as the node shows a blocked prompt: ACP's options numbered from 1, in its order.
pub fn blocked(p: &wire::Permission) -> BlockedPrompt {
    let t = &p.tool_call;
    BlockedPrompt {
        id: p.id.clone(),
        kind: PromptKind::Permission,
        at: p.at,
        source: "hook".into(),
        questions: vec![],
        tool: Some(PromptTool {
            name: t["title"].as_str().unwrap_or("a tool").to_string(),
            input: t.get("rawInput").cloned().unwrap_or(Value::Null),
            kind: tool_kind(t["kind"].as_str()),
            command: t["rawInput"]["command"].as_str().map(str::to_string),
            file: t["locations"][0]["path"].as_str().map(str::to_string),
            ..Default::default()
        }),
        plan: None,
        options: p
            .options
            .iter()
            .enumerate()
            .map(|(i, o)| PromptOption {
                n: i as u32 + 1,
                label: o["name"].as_str().unwrap_or("").to_string(),
                description: o["kind"].as_str().map(|k| k.replace('_', " ")),
                preview: None,
            })
            .collect(),
        options_from: None,
        asked_by: None,
        warning: None,
        tool_use_id: t["toolCallId"].as_str().map(str::to_string),
    }
}

fn capabilities() -> ext::SessionCapabilities {
    ext::SessionCapabilities {
        say: Some(ext::SayCapabilities {
            while_working: ext::WhileWorking::Queue,
            multiline: true,
            pictures: None,
            files: None,
        }),
        queue: Some(ext::QueueCapabilities { edit: true, send_now: true }),
        interrupt: true,
        prompts: Some(ext::PromptCapabilities {
            kinds: vec![PromptKind::Permission],
            answer: Some(ext::AnswerCapabilities::default()),
        }),
        commands: false,
        subagents: false,
        transcript: true,
        mcp: true,
    }
}

fn info(v: &SessionView) -> SessionInfo {
    let status = match v.state {
        State::Idle => Status::Idle,
        State::Working => Status::Working,
        State::Blocked => Status::Blocked,
        State::Ended => Status::Unknown,
    };
    let meta = SessionMeta {
        harness: Some(v.agent.clone()),
        tab: Some(v.label.clone()),
        status: Some(status),
        status_changed_at: Some(v.state_changed_at),
        running: Some(true),
        deliverable: Some(true),
        prompt: Some(v.permission.as_ref().map(blocked)),
        queued: Some(
            v.queue
                .iter()
                .map(|q| QueuedMessage {
                    text: q.text.clone(),
                    at: q.at,
                    from: q.from.clone(),
                    message_id: q.message_id.clone(),
                })
                .collect(),
        ),
        capabilities: Some(capabilities()),
        ..Default::default()
    };
    SessionInfo {
        session_id: v.session_id.clone(),
        cwd: Some(v.cwd.clone()),
        title: Some(v.label.clone()),
        updated_at: None,
        meta: Some(ext::meta_with(meta_key::SESSION, &meta)),
    }
}

pub struct Shared(pub Arc<Plugin>);

fn session_id(p: &Value) -> Result<String, RpcError> {
    p["sessionId"].as_str().map(str::to_string).ok_or_else(|| RpcError::invalid_params("sessionId"))
}

#[async_trait]
impl Handler for Shared {
    async fn request(&self, peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
        let plugin = &self.0;
        match method {
            acp::method::INITIALIZE => {
                let req: InitializeRequest = params(p)?;
                let node: NodeMeta = ext::get_meta(req.client_capabilities.meta.as_ref(), meta_key::NODE)
                    .map_err(RpcError::invalid_params)?
                    .ok_or_else(|| RpcError::refused("fleetlayer-acp runs under a Fleetlayer node"))?;
                let config: Config = if node.config.is_null() {
                    Config::default()
                } else {
                    serde_json::from_value(node.config).map_err(|e| RpcError::invalid_params(format!("config: {e}")))?
                };
                let names: Vec<String> = config.agents.keys().cloned().collect();
                if plugin.settings.set(Settings { home: PathBuf::from(&node.home), agents: config.agents }).is_ok() {
                    *plugin.node.lock().expect("node") = Some(peer.clone());
                    tokio::spawn(keep_connected(plugin.clone(), peer.clone()));
                }
                let meta = PluginMeta {
                    protocol: fleetlayer_protocol::PROTOCOL,
                    roles: Roles {
                        harness: Some(HarnessRole {
                            harnesses: names,
                            deliver: true,
                            transcripts: true,
                            prepare: false,
                            locate: true,
                            list: true,
                            say: true,
                            answer: true,
                            create: true,
                            interrupt: true,
                            send_now: true,
                            hosts: true,
                            withdraw: true,
                            capabilities: Some(capabilities()),
                        }),
                        ..Default::default()
                    },
                };
                answer(&InitializeResponse {
                    protocol_version: fleetlayer_protocol::ACP_PROTOCOL,
                    agent_capabilities: Capabilities {
                        meta: Some(ext::meta_with(meta_key::PLUGIN, &meta)),
                        ..Default::default()
                    },
                    agent_info: Some(Implementation {
                        name: "fleetlayer-acp".into(),
                        title: Some("ACP agents".into()),
                        version: env!("CARGO_PKG_VERSION").into(),
                    }),
                    auth_methods: vec![],
                })
            }
            ext::method::PING => Ok(json!({})),
            acp::method::SESSION_LIST => {
                // With the host away, nothing is listed: the node keeps what it knew and the status says why.
                let views = plugin.views().await.unwrap_or_default();
                let sessions = views.iter().filter(|v| v.state != State::Ended).map(info).collect();
                answer(&ListSessionsResponse { sessions, next_cursor: None })
            }
            ext::method::SESSION_DELIVER => {
                let d: Deliver = params(p)?;
                let r: Value = plugin
                    .call(
                        method::PROMPT,
                        &json!({"sessionId": d.session_id, "text": d.text, "messageId": d.delivery_id}),
                    )
                    .await?;
                tracing::info!(session = %d.session_id, done = ?r["done"].as_str(), "delivered a message");
                answer(&Delivered { via: Via::HarnessChannel })
            }
            ext::method::HARNESS_SAY => {
                let r: ext::HarnessSay = params(p)?;
                if !r.images.is_empty() {
                    return Err(RpcError::refused("an ACP session here doesn't take pictures"));
                }
                let said: Value = plugin
                    .call(
                        method::PROMPT,
                        &json!({"sessionId": r.session_id, "text": r.text, "from": "person",
                                                   "messageId": r.message_id}),
                    )
                    .await?;
                answer(&ext::HarnessSaid { done: said["done"].as_str().unwrap_or("said").into() })
            }
            ext::method::HARNESS_ANSWER => {
                let r: ext::HarnessAnswer = params(p)?;
                let v = plugin.view(&r.session_id).await?;
                let perm = v
                    .permission
                    .filter(|x| x.id == r.prompt)
                    .ok_or_else(|| RpcError::new(code::PROMPT_GONE, "that prompt isn't showing any more"))?;
                let pick = r
                    .answers
                    .first()
                    .and_then(|a| a.pick)
                    .ok_or_else(|| RpcError::invalid_params("pick one option"))?;
                let option = perm
                    .options
                    .get((pick as usize).wrapping_sub(1))
                    .and_then(|o| o["optionId"].as_str())
                    .ok_or_else(|| RpcError::invalid_params(format!("the prompt has no option {pick}")))?;
                let _: Value = plugin
                    .call(method::ANSWER, &json!({"sessionId": r.session_id, "prompt": r.prompt, "optionId": option}))
                    .await?;
                Ok(json!({}))
            }
            ext::method::HARNESS_CREATE => {
                let r: ext::HarnessCreate = params(p)?;
                let start = wire::Start {
                    agent: plugin.spec(&r.harness)?,
                    cwd: r.cwd,
                    label: r.name.unwrap_or_else(|| r.harness.clone()),
                    mcp: r.mcp,
                    resume: r.resume,
                };
                let host = plugin.host()?;
                // Starting an agent (and loading a long session) can take a while.
                let v: Value = host.request_within(method::START, &start, Duration::from_secs(300)).await?;
                let id = v["sessionId"].as_str().ok_or_else(|| RpcError::internal("the host gave no session ID"))?;
                answer(&ext::HarnessCreated { session_id: id.to_string() })
            }
            ext::method::HARNESS_INTERRUPT => {
                let _: Value = plugin.call(method::CANCEL, &json!({"sessionId": session_id(&p)?})).await?;
                Ok(json!({}))
            }
            ext::method::HARNESS_SEND_NOW => {
                let _: Value = plugin.call(method::SEND_NOW, &json!({"sessionId": session_id(&p)?})).await?;
                Ok(json!({}))
            }
            ext::method::HARNESS_WITHDRAW => {
                let mid = p["messageId"].as_str().ok_or_else(|| RpcError::invalid_params("messageId"))?;
                let v: Value =
                    plugin.call(method::WITHDRAW, &json!({"sessionId": session_id(&p)?, "messageId": mid})).await?;
                Ok(json!({"done": v["done"], "text": v["text"]}))
            }
            acp::method::SESSION_CLOSE => {
                let _: Value = plugin.call(method::CLOSE, &json!({"sessionId": session_id(&p)?})).await?;
                Ok(json!({}))
            }
            ext::method::HARNESS_TRANSCRIPT => {
                if p.get("agentId").is_some_and(|a| !a.is_null()) {
                    return Err(RpcError::new(code::UNKNOWN_SESSION, "ACP sessions have no subagent transcripts"));
                }
                let v = plugin.view(&session_id(&p)?).await?;
                answer(&json!({"path": v.transcript, "format": crate::transcript::FORMAT}))
            }
            ext::method::HARNESS_TRANSCRIPTS => {
                let transcripts: Vec<ext::TranscriptFile> = plugin
                    .views()
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .map(|v| ext::TranscriptFile {
                        session_id: v.session_id,
                        agent_id: None,
                        path: v.transcript,
                        format: crate::transcript::FORMAT.into(),
                    })
                    .collect();
                Ok(json!({"transcripts": transcripts}))
            }
            ext::method::HARNESS_LOCATE => {
                let v = plugin.view(&session_id(&p)?).await?;
                if v.state == State::Ended && !v.loadable {
                    return Err(RpcError::new(
                        code::UNKNOWN_SESSION,
                        format!("{} can't load a session again, so this one can't be resumed", v.agent),
                    ));
                }
                answer(&ext::Located { cwd: v.cwd, harness: v.agent })
            }
            _ => Err(RpcError::method_not_found(method)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_permission_request_shows_with_acp_s_options_in_order() {
        let p = wire::Permission {
            id: "acp-1".into(),
            at: jiff::Timestamp::UNIX_EPOCH,
            tool_call: json!({"toolCallId": "t1", "title": "Run cargo test", "kind": "execute",
                              "rawInput": {"command": "cargo test"}}),
            options: vec![
                json!({"optionId": "a", "name": "Allow", "kind": "allow_once"}),
                json!({"optionId": "r", "name": "Reject", "kind": "reject_once"}),
            ],
        };
        let b = blocked(&p);
        assert_eq!(b.kind, PromptKind::Permission);
        let t = b.tool.unwrap();
        assert_eq!(
            (t.name.as_str(), t.kind.as_deref(), t.command.as_deref()),
            ("Run cargo test", Some("shell"), Some("cargo test"))
        );
        assert_eq!(
            b.options.iter().map(|o| (o.n, o.label.as_str())).collect::<Vec<_>>(),
            [(1, "Allow"), (2, "Reject")]
        );
        assert_eq!(b.options[0].description.as_deref(), Some("allow once"));
        assert_eq!(b.tool_use_id.as_deref(), Some("t1"));
    }

    #[test]
    fn config_names_each_agent() {
        let c: Config = serde_json::from_value(json!({"agents": {"gemini-acp": {"program": "gemini",
            "args": ["--experimental-acp"]}}}))
        .unwrap();
        assert_eq!(c.agents["gemini-acp"].args, ["--experimental-acp"]);
        assert!(serde_json::from_value::<Config>(json!({"agents": {"x": {"program": "x", "typo": 1}}})).is_err());
    }
}
