//! The door (sc-12801): where outside agents (`crate::outside_agents`) connect, on a listener of its own
//! (`door_listen`). It serves MCP over streamable HTTP at `/door/mcp`, with JSON answers only, plus `/door/healthz` and
//! `/healthz`. Nothing else is served.
//!
//! - Every POST stands alone: the agent's key (`Authorization: Bearer flk_out_…`) is checked on each one, and no MCP
//!   session ID is issued or believed.
//! - A request carrying an `Origin` header is refused: MCP clients send none, and browsers do.
//! - The body is at most [`BODY_MAX`] bytes, refused before it's read further.
//! - A bad key counts against its client's address (CF-Connecting-IP from a `door_trusted_proxies` peer, else the
//!   peer's own), [`BAD_KEYS_PER_MINUTE`] a minute. Over that, bad keys get 429. A good key is never refused for it,
//!   since a client's address can be shared or forged.
//! - A good key gets [`CALLS_PER_MINUTE`] requests a minute and [`AT_ONCE`] at a time. Messages are also held to the
//!   plane's limits (`authz::within_limits`: 60 an hour for an outside agent).
//! - A refused message says only that it can't go, unless the policy lets the agent message that target, so the door
//!   never tells an outside agent which sessions exist or who owns them. The audit keeps the real reason.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{ConnectInfo, DefaultBodyLimit, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};

use crate::App;
use crate::outside_agents::{self, OutsideAgent};

/// The most a request body may hold: a message of [`outside_agents::OUTSIDE_AGENT_MAX_TEXT`] and JSON-RPC around it.
pub const BODY_MAX: usize = outside_agents::OUTSIDE_AGENT_MAX_TEXT + 4 * 1024;
/// Bad keys one client address may try in a minute before the rest get 429.
pub const BAD_KEYS_PER_MINUTE: usize = 10;
/// Requests one outside agent may make in a minute, every method counted.
pub const CALLS_PER_MINUTE: usize = 120;
/// Requests one outside agent may have in progress at once.
pub const AT_ONCE: usize = 2;
/// The most live sessions `agents` considers.
const AGENTS_MAX: usize = 500;
/// Times one outside agent may call `agents` in a minute: each call decides the policy once per session.
pub const AGENTS_PER_MINUTE: usize = 6;
/// Requests to shared tools (`tools` naming one, and `tool_call`) one outside agent may make in a minute.
pub const TOOL_USES_PER_MINUTE: usize = 20;
/// Bad keys recorded one by one in a minute, across every client; the rest of that minute are summed up in one row.
pub const BAD_KEY_ROWS_PER_MINUTE: usize = 100;
/// Client addresses the door keeps a count of bad keys for. Past this, a new address's bad key gets 429.
const ADDRESSES_MAX: usize = 10_000;
/// The longest `to` the door reads: longer than any address can be.
const TO_MAX: usize = 256;

/// The MCP protocol versions the door speaks, newest first.
const PROTOCOLS: &[&str] = &["2025-06-18", "2025-03-26"];
const MANUAL_URI: &str = "fleetlayer://door/manual.md";
const MANUAL: &str = include_str!("../door/manual.md");

/// What a refused message says when the policy doesn't let the agent write to that target: the same words whether
/// the target exists or not.
pub fn cannot_message(to: &str) -> String {
    format!("You can't send messages to {to}. Ask the person who set you up to allow it.")
}

/// The door's state beside the plane's: its limits, kept in memory (a restart forgives them).
struct Door {
    app: Arc<App>,
    trusted: Vec<(IpAddr, u8)>,
    /// Bad keys by client address: when each was tried, in the last minute.
    bad: Mutex<HashMap<String, Vec<i64>>>,
    /// Requests by agent ID, in the last minute.
    calls: Mutex<HashMap<String, Vec<i64>>>,
    /// Calls of `agents` by agent ID, in the last minute.
    lists: Mutex<HashMap<String, Vec<i64>>>,
    /// Requests to shared tools by agent ID, in the last minute.
    tool_uses: Mutex<HashMap<String, Vec<i64>>>,
    /// Bad keys recorded in the audit in the current window: (when it started, how many). A window is the minute from
    /// the first bad key after the last one ended, never a calendar minute, so a burst is counted whole.
    audited: Mutex<(i64, usize)>,
    /// Requests in progress, by agent ID.
    busy: Mutex<HashMap<String, usize>>,
}

/// The door's router, for its own listener.
pub fn router(app: Arc<App>, trusted: Vec<(IpAddr, u8)>) -> Router {
    let door = Arc::new(Door {
        app,
        trusted,
        bad: Mutex::default(),
        calls: Mutex::default(),
        lists: Mutex::default(),
        tool_uses: Mutex::default(),
        audited: Mutex::default(),
        busy: Mutex::default(),
    });
    Router::new()
        .route("/door/mcp", post(mcp).get(no_stream).delete(no_stream))
        .route("/door/healthz", get(healthz))
        .route("/healthz", get(healthz))
        .layer(DefaultBodyLimit::max(BODY_MAX))
        .layer(axum::middleware::from_fn(fleetlayer_web::style_errors))
        .with_state(door)
}

/// A fixed answer once the database answers: no version, no counts.
async fn healthz(State(door): State<Arc<Door>>) -> Response {
    match sqlx::query("SELECT 1").execute(&door.app.db).await {
        Ok(_) => "ok\n".into_response(),
        Err(_) => (StatusCode::SERVICE_UNAVAILABLE, "not ready\n").into_response(),
    }
}

/// The door opens no stream of its own and keeps no sessions.
async fn no_stream() -> Response {
    (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "POST")], "POST JSON-RPC to this address\n").into_response()
}

fn now_ms() -> i64 {
    crate::db::now_ms()
}

/// Count one more in `map[key]` within the last minute, unless it already holds `max`. Answers whether it fit.
fn take(map: &Mutex<HashMap<String, Vec<i64>>>, key: &str, max: usize) -> bool {
    let now = now_ms();
    let mut m = map.lock().unwrap_or_else(|e| e.into_inner());
    m.retain(|_, v| {
        v.retain(|t| now - t < 60_000);
        !v.is_empty()
    });
    if !m.contains_key(key) && m.len() >= ADDRESSES_MAX {
        return false;
    }
    let v = m.entry(key.to_string()).or_default();
    if v.len() >= max {
        return false;
    }
    v.push(now);
    true
}

impl Door {
    /// The client's address: CF-Connecting-IP when the connection comes from a trusted proxy, else the peer's own.
    /// An IPv6 address counts as its /64 ([`bucket`]).
    fn client(&self, peer: IpAddr, headers: &HeaderMap) -> String {
        if self.trusted.iter().any(|r| crate::node_tokens::in_range(peer, *r))
            && let Some(ip) = headers
                .get("cf-connecting-ip")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<IpAddr>().ok())
        {
            return bucket(ip);
        }
        bucket(peer)
    }

    /// The agent `key` belongs to, or a refusal. A bad key counts against `client`, and is recorded (repeats within a
    /// minute fold into one audit row).
    async fn agent(&self, key: Option<&str>, client: &str) -> Result<OutsideAgent, Box<Response>> {
        if let Some(k) = key.filter(|k| outside_agents::is_key(k))
            && let Ok(Some(agent)) = outside_agents::for_key(&self.app.db, k).await
        {
            // Its person has left the plane: the key opens nothing (hosted audit, #633).
            if self.app.authz.fleet(&self.app.db).await.is_ok_and(|f| outside_agents::person_present(&f, &agent)) {
                return Ok(agent);
            }
            return Err(Box::new((StatusCode::FORBIDDEN, "this agent's person has left\n").into_response()));
        }
        if !take(&self.bad, client, BAD_KEYS_PER_MINUTE) {
            return Err(Box::new(
                (StatusCode::TOO_MANY_REQUESTS, [(header::RETRY_AFTER, "60")], "too many bad keys\n").into_response(),
            ));
        }
        let id = key.and_then(outside_agents::key_id).unwrap_or("none");
        let (subject, reason) = {
            let now = now_ms();
            let mut a = self.audited.lock().unwrap_or_else(|e| e.into_inner());
            if a.1 == 0 || now - a.0 >= 60_000 {
                *a = (now, 0);
            }
            a.1 += 1;
            match a.1 {
                n if n <= BAD_KEY_ROWS_PER_MINUTE => {
                    (format!("door client {client}"), format!("no outside agent has this key (key ID {id})"))
                }
                // One row for the rest of the minute, whatever their addresses (repeats fold into it).
                _ => (
                    "door clients".to_string(),
                    format!(
                        "more than {BAD_KEY_ROWS_PER_MINUTE} bad keys this minute; the rest aren't recorded one by one"
                    ),
                ),
            }
        };
        let e = crate::audit::Entry {
            decision: "denied".into(),
            subject,
            verb: "outside_agent.key".into(),
            target: "door".into(),
            reason,
        };
        let _ = self.app.audit.record(&self.app.db, crate::db::DEFAULT_TENANT, e).await;
        Err(Box::new((StatusCode::UNAUTHORIZED, "This key doesn't open the door.\n").into_response()))
    }
}

/// A client's address as the door counts it: an IPv4 address as it is, an IPv6 address as its /64, which one client
/// can rotate through freely.
fn bucket(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(a) => a.to_string(),
        IpAddr::V6(a) => match a.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => {
                let s = a.segments();
                format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
            }
        },
    }
}

/// One request in progress for an agent, released when dropped.
struct Busy<'a>(&'a Door, String);

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        let mut b = self.0.busy.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = b.get_mut(&self.1) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                b.remove(&self.1);
            }
        }
    }
}

async fn mcp(
    State(door): State<Arc<Door>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if headers.contains_key(header::ORIGIN) {
        return (StatusCode::FORBIDDEN, "The door doesn't take requests from web pages.\n").into_response();
    }
    let client = door.client(peer.ip(), &headers);
    let key = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim);
    let agent = match door.agent(key, &client).await {
        Ok(a) => a,
        Err(r) => return *r,
    };
    if !take(&door.calls, &agent.id, CALLS_PER_MINUTE) {
        return (StatusCode::TOO_MANY_REQUESTS, [(header::RETRY_AFTER, "60")], "too many requests this minute\n")
            .into_response();
    }
    let _busy = {
        let mut b = door.busy.lock().unwrap_or_else(|e| e.into_inner());
        let n = b.entry(agent.id.clone()).or_default();
        if *n >= AT_ONCE {
            return (StatusCode::TOO_MANY_REQUESTS, "wait for your other requests to finish\n").into_response();
        }
        *n += 1;
        Busy(&door, agent.id.clone())
    };
    let Ok(msg) = serde_json::from_slice::<Value>(&body) else {
        return rpc_error(Value::Null, -32700, "the body isn't JSON");
    };
    if msg.is_array() {
        return rpc_error(Value::Null, -32600, "send one JSON-RPC message per request");
    }
    let method = msg.get("method").and_then(Value::as_str).unwrap_or_default();
    // A notification or a response from the client: nothing to answer.
    let Some(id) = msg.get("id").cloned() else { return StatusCode::ACCEPTED.into_response() };
    if msg.get("method").is_none() {
        return StatusCode::ACCEPTED.into_response();
    }
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let result = match method {
        "initialize" => Ok(initialize(&params)),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tools()})),
        "tools/call" => Ok(call(&door, &agent, &client, &params).await),
        "resources/list" => Ok(json!({"resources": [{
            "uri": MANUAL_URI,
            "name": "manual",
            "title": "Writing to someone's agents",
            "description": "How to use this connection: your address, the tools and the limits.",
            "mimeType": "text/markdown",
        }]})),
        "resources/read" => match params.get("uri").and_then(Value::as_str) {
            Some(MANUAL_URI) => {
                Ok(json!({"contents": [{"uri": MANUAL_URI, "mimeType": "text/markdown", "text": MANUAL}]}))
            }
            _ => Err((-32002, "no such resource".to_string())),
        },
        _ => Err((-32601, format!("the door has no method {method:?}"))),
    };
    match result {
        Ok(r) => axum::Json(json!({"jsonrpc": "2.0", "id": id, "result": r})).into_response(),
        Err((code, text)) => rpc_error(id, code, &text),
    }
}

fn rpc_error(id: Value, code: i64, text: &str) -> Response {
    axum::Json(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": text}})).into_response()
}

fn initialize(params: &Value) -> Value {
    let asked = params.get("protocolVersion").and_then(Value::as_str);
    let version = asked.filter(|v| PROTOCOLS.contains(v)).unwrap_or(PROTOCOLS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": {"tools": {}, "resources": {}},
        "serverInfo": {"name": "fleetlayer-door", "title": "Fleetlayer"},
        "instructions": format!(
            "This connection lets you message a person's AI agents, start new ones and use their shared tools. Read {MANUAL_URI} first: it explains \
             your address, the tools and the limits."
        ),
    })
}

fn tools() -> Value {
    json!([
        {
            "name": "agents",
            "title": "Agents you may write to",
            "description": "The agents you may send messages to, each with a line on what it does.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
        },
        {
            "name": "msg_send",
            "title": "Send a message",
            "description": "Send a message to one of the agents `agents` lists. Answers with the message's ID.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "to": {"type": "string", "description": "The agent's address, as `agents` gives it."},
                    "text": {"type": "string", "description": "The message, at most 16 KiB."},
                    "id": {"type": "string", "description": "Your own ID for this message (letters, digits, dots, dashes, underscores; at most 64), so a retry is never delivered twice. Optional."},
                },
                "required": ["to", "text"],
                "additionalProperties": false,
            },
        },
        {
            "name": "inbox",
            "title": "Answers to you",
            "description": "Answers agents sent you, oldest first, 50 at a time. Pass the last answer's id as `after` for the next ones, and `wait` to wait for one when there's none yet. Answers are kept 14 days.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "after": {"type": "integer", "description": "Only answers after this one. Optional."},
                    "wait": {"type": "integer", "minimum": 0, "maximum": 25, "description": "When there's no answer yet, wait up to this many seconds for one. Optional."},
                },
                "additionalProperties": false,
            },
        },
        {
            "name": "session_start",
            "title": "Start an agent",
            "description": "Start a new agent session on one of your person's machines and send it your message. Answers with the session's address and the message's ID: its answers arrive in your inbox.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": {"type": "string", "description": "What you want the new agent to do, at most 16 KiB."},
                    "machine": {"type": "string", "description": "The machine to start it on. Optional: your person's machine with the most room."},
                    "name": {"type": "string", "description": "The session's name. Optional: the machine picks one."},
                    "folder": {"type": "string", "description": "The folder it works in, a full path or one under ~/. Optional: a scratch folder of its own."},
                    "harness": {"type": "string", "description": "The agent to run, such as claude or codex. Optional: the machine's default."},
                },
                "required": ["text"],
                "additionalProperties": false,
            },
        },
        {
            "name": "tools",
            "title": "Shared tools you may use",
            "description": "Without `tool`: the shared tools you may use, such as a media library's. With `tool`: that tool's own tools and what each takes, to call with tool_call.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tool": {"type": "string", "description": "A shared tool as the list names it, such as arr@server. Optional."},
                },
                "additionalProperties": false,
            },
        },
        {
            "name": "tool_call",
            "title": "Use a shared tool",
            "description": "Call one of a shared tool's own tools, as `tools` describes them. Answers with what the tool answered.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tool": {"type": "string", "description": "The shared tool, such as arr@server."},
                    "name": {"type": "string", "description": "The tool's own tool to call, as `tools` with `tool` lists it."},
                    "arguments": {"type": "object", "description": "Its arguments. Optional."},
                },
                "required": ["tool", "name"],
                "additionalProperties": false,
            },
        },
    ])
}

/// A tool's answer: its text, and whether it's an error.
fn tool_result(text: String, error: bool) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": error})
}

async fn call(door: &Door, agent: &OutsideAgent, client: &str, params: &Value) -> Value {
    let app = &door.app;
    let args = params.get("arguments").cloned().unwrap_or(json!({}));
    match params.get("name").and_then(Value::as_str) {
        Some("agents") => {
            if !take(&door.lists, &agent.id, AGENTS_PER_MINUTE) {
                return tool_result(
                    "You've asked for the list several times this minute: ask again later.".into(),
                    true,
                );
            }
            let list = agents(app, agent).await;
            let text = if list.is_empty() {
                "You can't send messages to anyone yet. Ask the person who set you up.".to_string()
            } else {
                serde_json::to_string_pretty(&list).unwrap_or_default()
            };
            let mut r = tool_result(text, false);
            r["structuredContent"] = json!({"agents": list});
            r
        }
        Some("msg_send") => {
            let (Some(to), Some(text)) =
                (args.get("to").and_then(Value::as_str), args.get("text").and_then(Value::as_str))
            else {
                return tool_result("msg_send needs `to` and `text`".into(), true);
            };
            let own = args.get("id").and_then(Value::as_str);
            match send(app, agent, client, to, text, own).await {
                Ok(id) => {
                    let waiting = crate::outside_waiting::is_waiting(&app.db, &id).await;
                    let text = if waiting {
                        format!(
                            "{to} isn't running now. Your message waits for it for up to a day, and is delivered when it \
                             starts. Its message ID is {id}."
                        )
                    } else {
                        format!("Sent to {to}. Its message ID is {id}.")
                    };
                    let mut r = tool_result(text, false);
                    r["structuredContent"] = json!({"id": id, "waiting": waiting});
                    r
                }
                Err(text) => tool_result(text, true),
            }
        }
        Some("inbox") => {
            let after = args.get("after").and_then(Value::as_i64).unwrap_or(0);
            let wait = std::time::Duration::from_secs(args.get("wait").and_then(Value::as_u64).unwrap_or(0));
            match crate::outside_inbox::read_waiting(&app.db, &agent.id, after, wait).await {
                Ok(list) => {
                    let text = if list.is_empty() {
                        "No answers since then.".to_string()
                    } else {
                        serde_json::to_string_pretty(&list).unwrap_or_default()
                    };
                    let mut r = tool_result(text, false);
                    r["structuredContent"] = json!({"answers": list});
                    r
                }
                Err(e) => {
                    tracing::warn!("reading an outside agent's inbox: {e}");
                    tool_result("Your inbox can't be read just now: try again later.".into(), true)
                }
            }
        }
        Some("session_start") => {
            let Some(text) = args.get("text").and_then(Value::as_str) else {
                return tool_result("session_start needs `text`: what you want the new agent to do".into(), true);
            };
            let arg = |k: &str| args.get(k).and_then(Value::as_str).map(str::to_string);
            let ask = crate::outside_start::Ask {
                node: arg("machine"),
                tab: arg("name"),
                cwd: arg("folder"),
                harness: arg("harness"),
            };
            match start(app, agent, client, ask, text).await {
                Ok((address, id)) => {
                    let mut r = tool_result(
                        format!(
                            "Started {address}. Your message (ID {id}) reaches it as soon as it's running, and its answers \
                             arrive in your inbox."
                        ),
                        false,
                    );
                    r["structuredContent"] = json!({"address": address, "id": id});
                    r
                }
                Err(text) => tool_result(text, true),
            }
        }
        Some("tools") => match args.get("tool").and_then(Value::as_str) {
            None => {
                let list = crate::door_tools::list(app, agent).await;
                let text = if list.is_empty() {
                    "You can't use any shared tools yet. Ask the person who set you up.".to_string()
                } else {
                    serde_json::to_string_pretty(&list).unwrap_or_default()
                };
                let mut r = tool_result(text, false);
                r["structuredContent"] = json!({"tools": list});
                r
            }
            Some(tool) => {
                if !take(&door.tool_uses, &agent.id, TOOL_USES_PER_MINUTE) {
                    return tool_result("You've used shared tools a lot this minute: try again later.".into(), true);
                }
                match crate::door_tools::request(app, agent, tool, "tools/list", json!({})).await {
                    Ok(v) => {
                        let tools = v.get("tools").cloned().unwrap_or(json!([]));
                        let mut r = tool_result(serde_json::to_string_pretty(&tools).unwrap_or_default(), false);
                        r["structuredContent"] = json!({"tools": tools});
                        r
                    }
                    Err(text) => tool_result(text, true),
                }
            }
        },
        Some("tool_call") => {
            let (Some(tool), Some(name)) =
                (args.get("tool").and_then(Value::as_str), args.get("name").and_then(Value::as_str))
            else {
                return tool_result("tool_call needs `tool` and `name`".into(), true);
            };
            if !take(&door.tool_uses, &agent.id, TOOL_USES_PER_MINUTE) {
                return tool_result("You've used shared tools a lot this minute: try again later.".into(), true);
            }
            let arguments = args.get("arguments").cloned().unwrap_or(json!({}));
            let params = json!({"name": name, "arguments": arguments});
            match crate::door_tools::request(app, agent, tool, "tools/call", params).await {
                // The tool's own answer, as it gave it: its content, whether it's an error, its structured content.
                Ok(v) if v.get("content").is_some_and(Value::is_array) => v,
                Ok(_) => tool_result(format!("{tool} gave an answer that isn't a tool's result."), true),
                Err(text) => tool_result(text, true),
            }
        }
        Some(other) => tool_result(
            format!(
                "there's no tool named {other:?}: the tools are agents, msg_send, inbox, session_start, tools and \
                 tool_call"
            ),
            true,
        ),
        None => tool_result("name the tool to call".into(), true),
    }
}

/// [`outside_agents::send`] from the door, with what the agent may be told. When the policy doesn't let `agent` message
/// `to` (checked first, quietly), every refusal reads the same, so it never learns whether `to` exists. When it does,
/// the refusal's own words come back (a limit, a session that isn't running). Either way the audit has the reason.
pub async fn send(
    app: &Arc<App>,
    agent: &OutsideAgent,
    client: &str,
    to: &str,
    text: &str,
    own_id: Option<&str>,
) -> Result<String, String> {
    if text.len() > outside_agents::OUTSIDE_AGENT_MAX_TEXT {
        return Err(format!("A message is at most {} KiB.", outside_agents::OUTSIDE_AGENT_MAX_TEXT / 1024));
    }
    if to.len() > TO_MAX || crate::route::split_target(to).is_none() {
        return Err("That isn't an agent's address: use one that `agents` lists.".to_string());
    }
    let from = agent.address();
    let may = crate::authz::may_quietly(app, &agent.tenant, &from, "message", to).await;
    if let Some(id) = own_id {
        crate::outside_inbox::check_client_id(id)?;
    }
    let out = outside_agents::send(app, agent, to, text.to_string(), own_id).await;
    let (decision, reason) = match &out {
        Ok(id) => ("allowed", format!("message {id}, key {}, from {client}", agent.id)),
        Err(e) => ("denied", format!("key {}, from {client}: {}", agent.id, e.message)),
    };
    let e = crate::audit::Entry {
        decision: decision.into(),
        subject: from,
        verb: "outside_agent.message".into(),
        target: to.into(),
        reason,
    };
    let _ = app.audit.record(&app.db, &agent.tenant, e).await;
    out.map_err(|e| if may { e.message } else { cannot_message(to) })
}

/// The door's `session_start`: start a session as `agent` ([`crate::outside_start`]), then send it `text` as one of the
/// agent's messages, which waits for it to run. Answers the session's address and the message's ID. A start the policy
/// doesn't allow reads the same whether that machine exists or not; the audit has the reason.
pub(crate) async fn start(
    app: &Arc<App>,
    agent: &OutsideAgent,
    client: &str,
    ask: crate::outside_start::Ask,
    text: &str,
) -> Result<(String, String), String> {
    if text.len() > outside_agents::OUTSIDE_AGENT_MAX_TEXT {
        return Err(format!("A message is at most {} KiB.", outside_agents::OUTSIDE_AGENT_MAX_TEXT / 1024));
    }
    // Asked quietly first, as for a message: a refusal for a machine it may not start on never says whether it exists.
    let from = agent.address();
    if let Some(m) = ask.node.as_deref().filter(|m| !m.trim().is_empty()) {
        let target = format!("{}@{m}", ask.tab.as_deref().filter(|t| !t.trim().is_empty()).unwrap_or("new"));
        if !crate::authz::may_quietly(app, &agent.tenant, &from, "start", &target).await {
            let e = crate::audit::Entry {
                decision: "denied".into(),
                subject: from,
                verb: "outside_agent.start".into(),
                target,
                reason: format!("key {}, from {client}: the policy doesn't let it start sessions there", agent.id),
            };
            let _ = app.audit.record(&app.db, &agent.tenant, e).await;
            return Err(format!("You can't start agents on {m}. Ask the person who set you up to allow it."));
        }
    }
    let started = crate::outside_start::start(app, agent, ask).await.map_err(|e| e.message)?;
    let address = format!("{}@{}", crate::route::started_name(&started), started.node);
    let id = send(app, agent, client, &address, text, None).await?;
    Ok((address, id))
}

/// The agents `agent` may message now: each session the plane knows that the policy lets it write to, with the `why:`
/// of the rule that allows it. Patterns are never listed, only the sessions they take in today.
pub async fn agents(app: &Arc<App>, agent: &OutsideAgent) -> Vec<Value> {
    let tenant = agent.tenant.as_str();
    let from = agent.address();
    let Ok(sessions) = crate::db::sessions(&app.db, tenant).await else { return vec![] };
    let mut seen = std::collections::BTreeSet::new();
    let mut out = vec![];
    // Live sessions with a tab first, then the first [`AGENTS_MAX`] of them: old ones never crowd out live ones.
    let live = sessions.into_iter().filter_map(|(node, data)| {
        let ended = !data.get("ended").is_none_or(Value::is_null);
        let tab = data.pointer("/meta/tab").and_then(Value::as_str).filter(|t| !t.is_empty())?;
        (!ended).then(|| format!("{tab}@{node}"))
    });
    for address in live.take(AGENTS_MAX) {
        if !seen.insert(address.clone()) || !crate::authz::may_quietly(app, tenant, &from, "message", &address).await {
            continue;
        }
        let about = crate::authz::allowed_because(app, tenant, &from, "message", &address).await;
        out.push(json!({"address": address, "about": about}));
    }
    out
}

#[cfg(test)]
#[path = "door_tests.rs"]
mod tests;
