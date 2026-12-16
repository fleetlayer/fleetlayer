//! Shared tools through the door (sc-8177): an outside agent has no node to open a tool stream from, so the control
//! plane opens one for it, as it, and speaks MCP over it. Each request is a stream of its own: the handshake, the one
//! request, then the end. Decided as a node's stream is: the sharing node's own `allow:` list and the policy's
//! `use_tool` here, then each call by the sharing node (`link/tool_call`, verb `call`), with the agent as the caller.
//! The stream is logged in `tool_connections` and rechecked while it runs like any other. A sensitive tool is never
//! reached this way.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::Message;
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};

use fleetlayer_protocol::link as l;

use crate::App;
use crate::outside_agents::OutsideAgent;

/// The most an answer from a tool may hold.
pub const ANSWER_MAX: usize = 1 << 20;
/// How long one request to a tool may take, the handshake included.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(90);
/// The MCP version the door asks a tool for.
const PROTOCOL: &str = "2025-06-18";

/// What a refused tool reads: the same whether the tool exists or not.
pub fn cannot_use(tool: &str) -> String {
    format!("You can't use {tool}. Ask the person who set you up to allow it.")
}

/// The shared tools `agent` may use now (`<tool>@<node>`, with the node's description of it): those whose node's
/// `allow:` takes the agent in and which the policy lets it use. A tool its node doesn't offer now isn't listed.
pub async fn list(app: &App, agent: &OutsideAgent) -> Vec<Value> {
    let from = agent.address();
    let tools = app.links.tools.lock().await.clone();
    let mut out = vec![];
    for ((tenant, node), list) in tools {
        if tenant != agent.tenant {
            continue;
        }
        for t in list {
            if t.not_offered.is_some() || t.sensitive || !t.allow.iter().any(|p| crate::acl::glob(p, &from)) {
                continue;
            }
            let target = format!("tool:{}@{node}", t.name);
            if crate::authz::may_quietly(app, &tenant, &from, "use_tool", &target).await {
                out.push(json!({"tool": format!("{}@{node}", t.name), "about": t.description}));
            }
        }
    }
    out.sort_by(|a, b| a["tool"].as_str().cmp(&b["tool"].as_str()));
    out
}

/// Ask `tool` (`<tool>@<node>`) `method` with `params` as `agent`, and answer its result. An error is text the agent
/// may read: a tool it may not use reads the same whether it exists or not.
pub async fn request(
    app: &Arc<App>,
    agent: &OutsideAgent,
    tool: &str,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    let tenant = agent.tenant.as_str();
    let from = agent.address();
    let Some((name, node)) = tool.rsplit_once('@').filter(|(n, h)| !n.is_empty() && !h.is_empty()) else {
        return Err("Name a tool as `tools` lists it, such as arr@server.".to_string());
    };
    let offered = app
        .links
        .tools
        .lock()
        .await
        .get(&(tenant.to_string(), node.to_string()))
        // A sensitive tool acts as its owner (their browser, their files): never through the door, whose streams
        // carry no strong approval's deadline.
        .and_then(|ts| ts.iter().find(|t| t.name == name && !t.sensitive))
        .map(|t| (t.allow.clone(), t.not_offered.clone()));
    let target = format!("tool:{name}@{node}");
    let allowed = match &offered {
        Some((allow, _)) => {
            allow.iter().any(|p| crate::acl::glob(p, &from))
                && crate::authz::may_quietly(app, tenant, &from, "use_tool", &target).await
        }
        None => false,
    };
    if !allowed {
        let e = crate::audit::Entry {
            decision: "denied".into(),
            subject: from,
            verb: "use_tool".into(),
            target,
            reason: "through the door: the tool's node or the policy doesn't let it in".into(),
        };
        let _ = app.audit.record(&app.db, tenant, e).await;
        return Err(cannot_use(tool));
    }
    if let Some((_, Some(why))) = &offered {
        return Err(format!("{tool} isn't available now: {why}"));
    }
    // Asked once more, out loud: the audit has it, and a limit or a rule's condition says why.
    crate::authz::check_why(app, tenant, &from, "use_tool", &target, None).await.map_err(|e| e.message)?;
    let server =
        app.links.peer(tenant, node).await.ok_or_else(|| format!("{node} is offline now: try again later."))?;
    let grants = vec![(from.clone(), "use_tool".to_string(), target.clone())];
    let pairing = app.streams.create_local(&app.db, tenant, name, node, &from, grants).await.map_err(|e| {
        tracing::warn!("opening a stream for an outside agent: {e}");
        "That tool can't be reached just now: try again later.".to_string()
    })?;
    let id = pairing.id.clone();
    let connecting = tokio::spawn(crate::streams::connect_local(app.clone(), pairing));
    let serve = l::ToolServe { stream_id: id.clone(), tool: name.to_string(), caller: from, label: None };
    if let Err(e) = server.request_within::<_, Value>(l::method::TOOL_SERVE, &serve, Duration::from_secs(20)).await {
        connecting.abort();
        app.streams.forget(&id).await;
        crate::streams::finish(app, &id, 0, 0, &format!("refused: {}", e.message)).await;
        return Err(format!("{tool} refused: {}", e.message));
    }
    let Some(leg) = connecting.await.ok().flatten() else {
        return Err(format!("{tool} didn't answer: try again later."));
    };
    match tokio::time::timeout(REQUEST_TIMEOUT, converse(leg, method, params)).await {
        Ok(r) => r,
        Err(_) => Err(format!("{tool} took longer than {} seconds.", REQUEST_TIMEOUT.as_secs())),
    }
}

/// The handshake, then `method`: its result, or the tool's error as text. The tool's end of input is sent after.
async fn converse(mut leg: crate::streams::LocalLeg, method: &str, params: Value) -> Result<Value, String> {
    let hello = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": PROTOCOL,
        "capabilities": {},
        "clientInfo": {"name": "fleetlayer-door", "version": env!("CARGO_PKG_VERSION")},
    }});
    let mut lines = Lines::default();
    send(&mut leg, &hello).await?;
    lines.answer(&mut leg, 1).await?;
    send(&mut leg, &json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await?;
    send(&mut leg, &json!({"jsonrpc": "2.0", "id": 2, "method": method, "params": params})).await?;
    let out = lines.answer(&mut leg, 2).await;
    let _ = leg.tx.send(Message::Binary(Vec::new().into())).await;
    out
}

async fn send(leg: &mut crate::streams::LocalLeg, v: &Value) -> Result<(), String> {
    leg.tx
        .send(Message::Binary(format!("{v}\n").into_bytes().into()))
        .await
        .map_err(|_| "the tool closed the connection".to_string())
}

/// Lines of JSON as the tool's frames bring them.
#[derive(Default)]
struct Lines {
    buf: Vec<u8>,
}

impl Lines {
    /// Read until the answer to request `id`: its result, or its error as text. A request from the tool is refused;
    /// a notification is passed over.
    async fn answer(&mut self, leg: &mut crate::streams::LocalLeg, id: i64) -> Result<Value, String> {
        loop {
            while let Some(at) = self.buf.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.buf.drain(..=at).collect();
                let Ok(m) = serde_json::from_slice::<Value>(&line) else { continue };
                if m.get("method").is_some() {
                    if let Some(rid) = m.get("id") {
                        let no = json!({"jsonrpc": "2.0", "id": rid, "error": {"code": -32601, "message": "not here"}});
                        send(leg, &no).await?;
                    }
                    continue;
                }
                if m.get("id").and_then(Value::as_i64) != Some(id) {
                    continue;
                }
                if let Some(e) = m.get("error") {
                    let text = e.get("message").and_then(Value::as_str).unwrap_or("it failed");
                    return Err(format!("The tool answered with an error: {text}"));
                }
                return Ok(m.get("result").cloned().unwrap_or(Value::Null));
            }
            match leg.rx.next().await {
                Some(Message::Binary(b)) if b.is_empty() => return Err("the tool ended the connection".into()),
                Some(Message::Binary(b)) => self.buf.extend_from_slice(&b),
                Some(Message::Text(t)) => self.buf.extend_from_slice(t.as_bytes()),
                Some(Message::Close(_)) | None => return Err("the tool closed the connection".into()),
                Some(_) => {}
            }
            if self.buf.len() > ANSWER_MAX {
                return Err(format!("The tool's answer is over {} KiB.", ANSWER_MAX / 1024));
            }
        }
    }
}

#[cfg(test)]
#[path = "door_tools_tests.rs"]
mod tests;
