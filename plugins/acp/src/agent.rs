//! The client side of the Agent Client Protocol, toward one agent process: start it, check its protocol version,
//! make or load a session, send prompts, cancel, and pass on what it sends back (its `session/update`s and its
//! `session/request_permission`s). Only standard ACP goes to the agent. The client declares no file system and no
//! terminal, so the agent uses its own tools, and its own permission prompts for them.

use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use fleetlayer_plugin::{Handler, Peer};
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use crate::wire::AgentSpec;

/// The ACP protocol version this client speaks. An agent that answers `initialize` with another is refused.
pub const PROTOCOL_VERSION: u64 = 1;

/// What an agent sends that the host acts on.
pub enum Event {
    /// A `session/update` notification's `update`.
    Update { session: String, update: Value },
    /// A `session/request_permission`: answered with `{outcome}` through `reply`.
    Permission { session: String, request: Value, reply: oneshot::Sender<Value> },
    /// A turn's `session/prompt` answered: sent through the same channel as the updates, after the ones that came
    /// before it, so the turn's last words are written before it ends.
    TurnEnded { session: String, result: Result<Value, RpcError> },
    /// The agent's process ended: why, in words.
    Exited(String),
}

pub struct Agent {
    pub peer: Peer,
    pub pid: u32,
    /// It can load a stored session again (`loadSession`).
    pub loadable: bool,
    /// The modes it offers for the session, as `session/new` answered (`{currentModeId, availableModes}`).
    pub modes: Option<Value>,
    /// Where its events go: a turn's end goes the same way.
    pub events: mpsc::UnboundedSender<Event>,
}

struct FromAgent {
    events: mpsc::UnboundedSender<Event>,
}

#[async_trait]
impl Handler for FromAgent {
    async fn request(&self, _peer: &Peer, method: &str, params: Value) -> Result<Value, RpcError> {
        match method {
            "session/request_permission" => {
                let session = params["sessionId"].as_str().unwrap_or_default().to_string();
                let (reply, answer) = oneshot::channel();
                if self.events.send(Event::Permission { session, request: params, reply }).is_err() {
                    return Ok(json!({"outcome": {"outcome": "cancelled"}}));
                }
                // Unanswered while the session lives: dropped (the session ended, or the turn was cancelled) is
                // ACP's `cancelled`.
                Ok(answer.await.unwrap_or_else(|_| json!({"outcome": {"outcome": "cancelled"}})))
            }
            // Not offered in `initialize`: the agent reads and runs things itself.
            _ => Err(RpcError::method_not_found(method)),
        }
    }

    async fn notification(&self, _peer: &Peer, method: &str, params: Value) {
        if method == "session/update" {
            let session = params["sessionId"].as_str().unwrap_or_default().to_string();
            let update = params.get("update").cloned().unwrap_or(Value::Null);
            let _ = self.events.send(Event::Update { session, update });
        }
    }

    fn notifications_in_order(&self) -> bool {
        true
    }
}

/// Start `spec`'s program in `cwd`, and check it speaks this ACP version. Its stderr goes to `log`.
pub async fn spawn(
    spec: &AgentSpec,
    cwd: &str,
    log: std::fs::File,
    events: mpsc::UnboundedSender<Event>,
) -> Result<(Agent, Value), String> {
    let mut cmd = tokio::process::Command::new(&spec.program);
    cmd.args(&spec.args)
        .current_dir(cwd)
        .envs(&spec.env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(log))
        .kill_on_drop(true);
    let mut child = cmd.spawn().map_err(|e| format!("starting {}: {e}", spec.program))?;
    let pid = child.id().unwrap_or(0);
    let stdin = child.stdin.take().ok_or("the agent has no stdin")?;
    let stdout = child.stdout.take().ok_or("the agent has no stdout")?;
    let (peer, reading) = fleetlayer_plugin::connect(stdout, stdin, Arc::new(FromAgent { events: events.clone() }));
    // The process's end, told once: its exit status when it exits, or its output closing.
    let exited = events.clone();
    tokio::spawn(async move {
        let status = child.wait().await;
        reading.abort();
        let why = match status {
            Ok(s) if s.success() => "the agent exited".to_string(),
            Ok(s) => format!("the agent exited ({s})"),
            Err(e) => format!("the agent couldn't be waited for: {e}"),
        };
        let _ = exited.send(Event::Exited(why));
    });
    let init = json!({
        "protocolVersion": PROTOCOL_VERSION,
        "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false},
        "clientInfo": {"name": "fleetlayer-acp", "title": "Fleetlayer", "version": env!("CARGO_PKG_VERSION")},
    });
    let answer: Value = peer
        .request_within("initialize", &init, Duration::from_secs(60))
        .await
        .map_err(|e| format!("{} didn't start as an ACP agent: {}", spec.program, e.message))?;
    check_version(&spec.program, &answer)?;
    let loadable = answer["agentCapabilities"]["loadSession"].as_bool().unwrap_or(false);
    Ok((Agent { peer, pid, loadable, modes: None, events }, answer))
}

/// The agent must answer with the version asked for: ACP's rule is that a client that can't speak the agent's
/// version closes the connection.
pub fn check_version(program: &str, init: &Value) -> Result<(), String> {
    match init["protocolVersion"].as_u64() {
        Some(PROTOCOL_VERSION) => Ok(()),
        Some(v) => Err(format!(
            "{program} speaks ACP version {v}, and Fleetlayer speaks version {PROTOCOL_VERSION}: update whichever is \
             older"
        )),
        None => Err(format!("{program} didn't say which ACP version it speaks")),
    }
}

/// ACP's `mcpServers` for a session: Fleetlayer's own server, given to this session alone.
pub fn mcp_servers(mcp: Option<&fleetlayer_protocol::ext::McpServer>) -> Value {
    match mcp {
        Some(m) => json!([{
            "name": "fleetlayer",
            "command": m.command,
            "args": m.args,
            "env": m.env.iter().map(|(k, v)| json!({"name": k, "value": v})).collect::<Vec<_>>(),
        }]),
        None => json!([]),
    }
}

impl Agent {
    /// A new session (`session/new`): its ID.
    pub async fn new_session(&mut self, cwd: &str, mcp: Value) -> Result<String, String> {
        let r: Value = self
            .peer
            .request_within("session/new", &json!({"cwd": cwd, "mcpServers": mcp}), Duration::from_secs(120))
            .await
            .map_err(|e| auth_words(&e))?;
        self.modes = r.get("modes").cloned().filter(|m| !m.is_null());
        r["sessionId"].as_str().map(str::to_string).ok_or_else(|| "the agent's new session had no ID".into())
    }

    /// Load a stored session again (`session/load`); the agent replays its history as updates first.
    pub async fn load_session(&mut self, id: &str, cwd: &str, mcp: Value) -> Result<(), String> {
        if !self.loadable {
            return Err("this agent can't load a session again (it doesn't offer loadSession)".into());
        }
        let r: Value = self
            .peer
            .request_within(
                "session/load",
                &json!({"sessionId": id, "cwd": cwd, "mcpServers": mcp}),
                Duration::from_secs(300),
            )
            .await
            .map_err(|e| auth_words(&e))?;
        self.modes = r.get("modes").cloned().filter(|m| !m.is_null());
        Ok(())
    }

    /// Set the session's mode, when the person picked one the agent offers.
    pub async fn set_mode(&self, id: &str, mode: &str) -> Result<(), String> {
        let offered = self
            .modes
            .as_ref()
            .and_then(|m| m["availableModes"].as_array())
            .is_some_and(|modes| modes.iter().any(|m| m["id"].as_str() == Some(mode)));
        if !offered {
            return Err(format!("the agent doesn't offer a mode named {mode}"));
        }
        self.peer
            .request_within::<_, Value>(
                "session/set_mode",
                &json!({"sessionId": id, "modeId": mode}),
                Duration::from_secs(30),
            )
            .await
            .map(|_| ())
            .map_err(|e| e.message)
    }

    /// Stop the running turn (`session/cancel`, a notification): its `session/prompt` then answers `cancelled`.
    pub fn cancel(&self, id: &str) {
        self.peer.notify("session/cancel", &json!({"sessionId": id}));
    }
}

/// An error from making or loading a session, in words: ACP's `auth_required` means the person signs the agent in
/// themselves, once, in a terminal.
fn auth_words(e: &RpcError) -> String {
    if e.code == -32000 {
        format!("the agent needs signing in first: run it once in a terminal and sign in ({})", e.message)
    } else {
        e.message.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_version_asked_for_is_taken() {
        assert!(check_version("gemini", &json!({"protocolVersion": 1})).is_ok());
        let e = check_version("gemini", &json!({"protocolVersion": 2})).unwrap_err();
        assert!(e.contains("version 2") && e.contains("version 1"), "{e}");
        assert!(check_version("gemini", &json!({})).is_err());
    }

    #[test]
    fn fleetlayer_s_server_goes_in_acp_s_own_shape() {
        let mut env = std::collections::BTreeMap::new();
        env.insert("FLEETLAYER_SESSION_ID".to_string(), "@start-1".to_string());
        let m = fleetlayer_protocol::ext::McpServer { command: "fleetlayer".into(), args: vec!["mcp".into()], env };
        assert_eq!(
            mcp_servers(Some(&m)),
            json!([{"name": "fleetlayer", "command": "fleetlayer", "args": ["mcp"],
                    "env": [{"name": "FLEETLAYER_SESSION_ID", "value": "@start-1"}]}])
        );
        assert_eq!(mcp_servers(None), json!([]));
    }
}
