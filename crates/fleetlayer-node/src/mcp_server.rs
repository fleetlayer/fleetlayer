//! Fleetlayer's own MCP server (`docs/mcp.md`): the tools in `fleetlayer_protocol::mcp`, served to this node's
//! sessions through `fleetlayer mcp serve`, which every session the node starts gets as an MCP server.
//!
//! `fleetlayer mcp serve` connects to the tools socket and writes one line, `{"mcp":"fleetlayer","sessionId":…,
//! "address":…}`: the caller fields every CLI command sends, from the session's environment, trusted exactly as
//! the CLI's are (only this node's Unix user can open the socket, and any of its processes could claim them). The
//! node answers `{"ok":true}`, and the connection then carries MCP, one JSON-RPC message per line.
//!
//! Each tool call becomes the request the same CLI command makes, with that caller (`crate::local::call`), so
//! identity, access rules, approvals and audit are a CLI call's. The lease tools open the leases authority's shared
//! tool on the caller's behalf, as `fleetlayer lease` does. A refusal comes back as a tool error with the node's own
//! words. Results are the node's JSON answer as text (and as `structuredContent`), cut at [`RESULT_MAX`].

use std::sync::Arc;
use std::time::Duration;

use fleetlayer_protocol::mcp;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use crate::Node;

/// The first line that asks for this server.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenRequest {
    /// Always `fleetlayer`.
    pub mcp: String,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub address: Option<String>,
}

/// The most text one result carries, in bytes: Claude Code writes a longer result to a file instead of showing it.
pub const RESULT_MAX: usize = 48 * 1024;

/// The most a transcript read asks for, in bytes, so its text fits in one result.
const TRANSCRIPT_MAX: u64 = 40 * 1024;

/// Serve one connection: answer the first line, then MCP until the caller hangs up.
pub async fn handle<R, W>(node: Arc<Node>, req: OpenRequest, r: BufReader<R>, mut w: W)
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    if req.mcp != mcp::SERVER_NAME {
        let e = json!({"error": format!("no MCP server named {:?} here (`fleetlayer mcp serve`)", req.mcp)});
        let _ = w.write_all(format!("{e}\n").as_bytes()).await;
        return;
    }
    if w.write_all(b"{\"ok\":true}\n").await.is_err() {
        return;
    }
    let caller = json!({"sessionId": req.session_id, "address": req.address});
    let (tx, mut rx) = mpsc::channel::<Value>(64);
    let writer = tokio::spawn(async move {
        while let Some(m) = rx.recv().await {
            if w.write_all(format!("{m}\n").as_bytes()).await.is_err() || w.flush().await.is_err() {
                break;
            }
        }
    });
    let mut lines = r.lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            let _ = tx.send(error(Value::Null, -32700, "not JSON")).await;
            continue;
        };
        // Notifications (initialized, cancelled) and responses need no answer.
        let Some(id) = msg.get("id").cloned().filter(|_| msg.get("method").is_some()) else { continue };
        let method = msg["method"].as_str().unwrap_or_default().to_string();
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        match method.as_str() {
            "initialize" => {
                let _ = tx.send(ok(id, initialize(&params))).await;
            }
            "ping" => {
                let _ = tx.send(ok(id, json!({}))).await;
            }
            "tools/list" => {
                let _ = tx.send(ok(id, json!({"tools": mcp::tools()}))).await;
            }
            "tools/call" => {
                // Calls run side by side: a lease waiting in line doesn't hold up a message.
                let (node, caller, tx) = (node.clone(), caller.clone(), tx.clone());
                tokio::spawn(async move {
                    let name = params["name"].as_str().unwrap_or_default();
                    let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
                    let result = match call(&node, &caller, name, &args).await {
                        Ok(r) => r.into_result(),
                        Err(e) => json!({"content": [{"type": "text", "text": e}], "isError": true}),
                    };
                    let _ = tx.send(ok(id, result)).await;
                });
            }
            other => {
                let _ = tx.send(error(id, -32601, &format!("method not found: {other}"))).await;
            }
        }
    }
    drop(tx);
    let _ = writer.await;
}

fn ok(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn initialize(params: &Value) -> Value {
    let asked = params["protocolVersion"].as_str().unwrap_or_default();
    let version = mcp::PROTOCOL_VERSIONS.iter().find(|v| **v == asked).unwrap_or(&mcp::PROTOCOL_VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": {"tools": {"listChanged": false}},
        "serverInfo": {"name": mcp::SERVER_NAME, "version": env!("CARGO_PKG_VERSION")},
        "instructions": mcp::INSTRUCTIONS,
    })
}

/// A tool's answer: the text the agent reads, and the node's JSON answer behind it.
struct Answer {
    text: String,
    data: Value,
}

impl Answer {
    fn json(data: Value) -> Answer {
        Answer { text: data.to_string(), data }
    }

    fn into_result(self) -> Value {
        let mut r = json!({"content": [{"type": "text", "text": cut(self.text, RESULT_MAX)}]});
        // structuredContent is an object; a list goes under a key.
        let data = if self.data.is_object() { self.data } else { json!({"items": self.data}) };
        if data.to_string().len() <= RESULT_MAX {
            r["structuredContent"] = data;
        }
        r
    }
}

/// `text` cut to at most `max` bytes, on a character boundary, saying how much was cut.
fn cut(mut text: String, max: usize) -> String {
    if text.len() <= max {
        return text;
    }
    let total = text.len();
    let mut at = max.saturating_sub(120);
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    text.truncate(at);
    text.push_str(&format!(
        "\n…[cut: {total} bytes in all; ask for less (a smaller tail or max, fewer sessions), or use the CLI]"
    ));
    text
}

fn s(args: &Value, k: &str) -> Option<String> {
    args[k].as_str().map(str::to_string).filter(|v| !v.is_empty())
}

fn n(args: &Value, k: &str) -> Option<u64> {
    args[k].as_u64()
}

fn b(args: &Value, k: &str) -> bool {
    args[k].as_bool() == Some(true)
}

fn list(args: &Value, k: &str) -> Vec<String> {
    match &args[k] {
        Value::Array(a) => a.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        // A comma-separated string, as the CLI takes it.
        Value::String(v) => v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
        _ => vec![],
    }
}

fn need(args: &Value, k: &str) -> Result<String, String> {
    s(args, k).ok_or_else(|| format!("{k} is required"))
}

/// What the node answered, or its refusal's words.
async fn local(node: &Arc<Node>, method: &str, p: Value) -> Result<Value, String> {
    crate::local::call(node.clone(), method, p).await.map_err(|e| e.message)
}

/// Every tool the server offers, for the test that each has a handler.
#[cfg(test)]
const HANDLED: &[&str] = &[
    "msg_send",
    "sessions",
    "fleet",
    "me",
    "transcript",
    "watch",
    "pages_reply",
    "session_start",
    "session_resume",
    "lease_acquire",
    "lease_release",
    "lease_list",
];

/// One tool call, as the CLI command it comes from would make it.
async fn call(node: &Arc<Node>, caller: &Value, name: &str, args: &Value) -> Result<Answer, String> {
    let why = s(args, "why");
    match name {
        "msg_send" => {
            let to = need(args, "to")?;
            let text = args["text"].as_str().filter(|t| !t.trim().is_empty()).ok_or("text is required")?;
            let v = local(
                node,
                "_fleetlayer.dev/message/send",
                json!({"to": to, "text": text, "why": why,
                "caller": caller}),
            )
            .await?;
            Ok(Answer { text: format!("Delivered to {to} ({}).", v["via"].as_str().unwrap_or("?")), data: v })
        }
        "sessions" => {
            let v = local(node, "node/sessions", json!({})).await?;
            let all = b(args, "all");
            let sessions: Vec<Value> = v["sessions"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|s| all || s["ended"].is_null())
                .cloned()
                .collect();
            Ok(Answer::json(json!({"node": v["node"], "sessions": sessions})))
        }
        "fleet" => Ok(Answer::json(local(node, "node/fleet", json!({})).await?)),
        "me" => Ok(Answer::json(local(node, "node/me", json!({"caller": caller})).await?)),
        "transcript" => {
            let to = need(args, "to")?;
            let (tail, offset) = (n(args, "tail"), n(args, "offset"));
            let tail = if offset.is_none() && tail.is_none() { Some(TRANSCRIPT_MAX) } else { tail };
            let types = list(args, "types");
            let req = json!({"to": to, "tail": tail.map(|t| t.min(TRANSCRIPT_MAX)), "offset": offset,
                "max": Some(n(args, "max").unwrap_or(TRANSCRIPT_MAX).min(TRANSCRIPT_MAX)),
                "before": n(args, "before"), "lineMax": n(args, "line_max").unwrap_or(16384),
                "types": (!types.is_empty()).then_some(types), "agentId": s(args, "agent"), "why": why,
                "caller": caller});
            let v = local(node, "node/transcript_read", req).await?;
            Ok(transcript_answer(v))
        }
        "watch" => {
            let w = mcp::Watch {
                channel: s(args, "channel"),
                subject: s(args, "subject"),
                kinds: list(args, "kinds"),
                session: s(args, "session"),
                status: list(args, "status"),
                duration: s(args, "duration").unwrap_or_else(|| "1d".into()),
                note: s(args, "note"),
            };
            let v = local(node, "node/watch", mcp::watch_request(&w, caller.clone())?).await?;
            let text = if v["fired"].as_bool() == Some(true) {
                format!("Already: {}. No watch was set.", v["summary"].as_str().unwrap_or("it matches now"))
            } else {
                format!(
                    "Watching ({}) until {}. One message comes when it happens, or at the deadline if it doesn't.",
                    v["id"].as_str().unwrap_or("?"),
                    v["expiresAt"].as_str().unwrap_or("?")
                )
            };
            Ok(Answer { text, data: v })
        }
        "pages_reply" => {
            let page = need(args, "page")?;
            let text = need(args, "text")?;
            let v = local(node, "node/pages_chat", json!({"page": page, "text": text, "why": why, "caller": caller}))
                .await?;
            Ok(Answer { text: format!("Posted in the chat of {page}."), data: v })
        }
        "session_start" | "session_resume" => {
            let cwd = s(args, "cwd");
            if let Some(c) = &cwd
                && !c.starts_with('/')
                && !c.starts_with('~')
            {
                return Err(format!("cwd {c:?}: give an absolute folder, or one under ~/"));
            }
            let mut req = json!({"tab": s(args, "tab"), "cwd": cwd, "on": s(args, "on"), "prompt": s(args, "prompt"),
                "model": s(args, "model"), "effort": s(args, "effort"), "notify": s(args, "notify"), "why": why,
                "caller": caller});
            if name == "session_start" {
                req["tab"] = json!(need(args, "tab")?);
                req["cwd"] = json!(cwd.ok_or("cwd is required")?);
                req["harness"] = json!(s(args, "harness"));
            } else {
                req["resume"] = json!(need(args, "session_id")?);
            }
            let v = crate::local::call(node.clone(), "node/session_open", req).await.map_err(|e| e.message)?;
            let mut text =
                format!("Started {}@{}.", v["tab"].as_str().unwrap_or("?"), v["node"].as_str().unwrap_or("?"));
            if let Some(e) = v["promptError"].as_str() {
                text.push_str(&format!(" The first prompt didn't go in: {e}"));
            }
            Ok(Answer { text: format!("{text} {v}"), data: v })
        }
        "lease_acquire" | "lease_release" | "lease_list" => lease(node, caller, name, args).await,
        other => Err(format!("Fleetlayer has no tool named {other:?}")),
    }
}

/// A transcript read: its text decoded, then where it is.
fn transcript_answer(v: Value) -> Answer {
    use base64::Engine as _;
    let data = v["data"].as_str().unwrap_or("");
    let bytes = base64::engine::general_purpose::STANDARD.decode(data).unwrap_or_else(|_| data.as_bytes().to_vec());
    let body = String::from_utf8_lossy(&bytes).into_owned();
    let (offset, next, size) =
        (v["offset"].as_u64().unwrap_or(0), v["next"].as_u64().unwrap_or(0), v["size"].as_u64().unwrap_or(0));
    let mut notes = String::new();
    if let Some(c) = v["cut"].as_u64().filter(|c| *c > 0) {
        notes.push_str(&format!(", {c} lines cut"));
    }
    if let Some(k) = v["skipped"].as_u64().filter(|k| *k > 0) {
        notes.push_str(&format!(", {k} lines of other types passed over"));
    }
    let footer = format!(
        "\n-- {} bytes of {size} (offset {offset}, next {next}{notes}); continue with offset {next}, or earlier \
         lines with tail and before {offset}",
        bytes.len()
    );
    // The footer always survives the cut.
    let text = cut(body.clone(), RESULT_MAX.saturating_sub(footer.len())) + &footer;
    let mut data = v;
    if let Some(o) = data.as_object_mut() {
        o.remove("data");
        o.insert("text".into(), json!(body));
    }
    Answer { text, data }
}

/// A lease tool: the leases authority's shared tool, opened as this caller, as `fleetlayer lease` does.
async fn lease(node: &Arc<Node>, caller: &Value, name: &str, args: &Value) -> Result<Answer, String> {
    let (tool, at) = leases_authority(node, caller, s(args, "at").as_deref()).await?;
    let (method, call_args) = match name {
        "lease_acquire" => {
            let payload = match &args["payload"] {
                Value::String(p) => serde_json::from_str(p).map_err(|e| format!("payload isn't JSON: {e}"))?,
                p => p.clone(),
            };
            // It follows the session; the authority refuses a caller its node doesn't know.
            let a = json!({"kind": need(args, "kind")?, "reason": need(args, "reason")?, "payload": payload,
                "wait": b(args, "wait"), "ttl": s(args, "ttl"), "idle": s(args, "idle"), "tie": "session",
                "or": list(args, "or")});
            ("acquire", a)
        }
        "lease_release" => ("release", json!({"id": n(args, "id").ok_or("id is required")?})),
        _ => ("list", json!({"kind": s(args, "kind"), "all": b(args, "all")})),
    };
    let v = shared_tool_call(node, caller, &tool, &at, method, call_args).await.map_err(|e| {
        if e.contains("--pid") {
            "this node doesn't know your session yet, so a lease can't follow it: run `fleetlayer lease acquire` in \
             a shell with --pid <the process doing the work>"
                .to_string()
        } else {
            e
        }
    })?;
    let text = match method {
        "release" => format!("Released lease #{}.", args["id"]),
        "acquire" => {
            let l = &v["lease"];
            match l["phase"].as_str() {
                Some("held") => format!(
                    "Holding {} lease #{} until {} at the latest. Release it when you're done (lease_release). {v}",
                    l["kind"].as_str().unwrap_or("?"),
                    l["id"],
                    l["expiresAt"].as_str().unwrap_or("?")
                ),
                Some("asking") => format!(
                    "Lease #{} waits for approval ({}). A message comes when it starts. {v}",
                    l["id"],
                    l["approval"].as_str().unwrap_or("asking the access policy")
                ),
                _ => v.to_string(),
            }
        }
        _ => v.to_string(),
    };
    Ok(Answer { text, data: v })
}

/// The leases authority's `(tool, node)`: the one `at` names (`<node>` or `<tool>@<node>`), else the one `leases`
/// tool this caller may use.
async fn leases_authority(node: &Arc<Node>, caller: &Value, at: Option<&str>) -> Result<(String, String), String> {
    if let Some(a) = at {
        return Ok(match a.rsplit_once('@') {
            Some((t, n)) => (t.to_string(), n.to_string()),
            None => ("leases".to_string(), a.to_string()),
        });
    }
    let me = local(node, "node/me", json!({"caller": caller})).await?;
    let found: Vec<(String, String)> = me["me"]["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| {
            let (tool, n) = t["name"].as_str()?.rsplit_once('@')?;
            (tool == "leases").then(|| (tool.to_string(), n.to_string()))
        })
        .collect();
    match &found[..] {
        [one] => Ok(one.clone()),
        [] => Err("no leases authority found: no node shares a `leases` tool this session may use (the me tool \
                   lists them). Name it with at"
            .into()),
        many => Err(format!(
            "several nodes share a `leases` tool ({}): choose one with at",
            many.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>().join(", ")
        )),
    }
}

/// How long a call to a shared tool may take: a lease that waits in line can take long.
const SHARED_CALL_LIMIT: Duration = Duration::from_secs(14 * 60);

/// One call to a shared tool on `at`, opened through the control plane as this caller (checked and audited like
/// `fleetlayer mcp`), on a connection of its own: its JSON answer, or its error's text.
async fn shared_tool_call(
    node: &Arc<Node>,
    caller: &Value,
    tool: &str,
    at: &str,
    method: &str,
    args: Value,
) -> Result<Value, String> {
    let open = json!({"tool": tool, "node": at, "sessionId": caller["sessionId"], "address": caller["address"]});
    let ws = crate::tools::open(node, &open.to_string()).await.map_err(|e| format!("{tool}@{at}: {e}"))?;
    let (ours, theirs) = tokio::io::duplex(1 << 20);
    let (tr, tw) = tokio::io::split(theirs);
    let piping = tokio::spawn(crate::tools::pipe(tr, tw, ws));
    let (r, mut w) = tokio::io::split(ours);
    let mut lines = BufReader::new(r).lines();
    let work = async {
        let mut send = async |v: Value| w.write_all(format!("{v}\n").as_bytes()).await.map_err(|e| e.to_string());
        send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18",
            "capabilities": {}, "clientInfo": {"name": "fleetlayer-mcp", "version": env!("CARGO_PKG_VERSION")}}}))
        .await?;
        while let Some(line) = lines.next_line().await.map_err(|e| e.to_string())? {
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
            if let (Some(id), Some(_)) = (v.get("id"), v.get("method")) {
                // A request from the tool (a ping).
                send(json!({"jsonrpc": "2.0", "id": id, "result": {}})).await?;
                continue;
            }
            if v["id"] == 1 {
                if let Some(e) = v.get("error") {
                    return Err(format!("{tool}@{at} refused to start: {}", e["message"].as_str().unwrap_or("?")));
                }
                send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await?;
                send(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                    "params": {"name": method, "arguments": args}}))
                .await?;
            } else if v["id"] == 2 {
                if let Some(e) = v.get("error") {
                    return Err(e["message"].as_str().unwrap_or("the tool refused the call").to_string());
                }
                let r = &v["result"];
                let text = r["content"][0]["text"].as_str().unwrap_or("").to_string();
                if r["isError"] == true {
                    return Err(text);
                }
                return Ok(if r["structuredContent"].is_object() {
                    r["structuredContent"].clone()
                } else {
                    serde_json::from_str(&text).unwrap_or(json!({"text": text}))
                });
            }
        }
        Err(format!("{tool}@{at} went away (its node or the control plane may be restarting)"))
    };
    let out = tokio::time::timeout(SHARED_CALL_LIMIT, work)
        .await
        .unwrap_or_else(|_| Err(format!("{tool}@{at} didn't answer within {}s", SHARED_CALL_LIMIT.as_secs())));
    piping.abort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_served_has_a_handler() {
        let tools = mcp::tools();
        let served: Vec<&str> = tools.as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
        let mut a = served.clone();
        a.sort();
        let mut h = HANDLED.to_vec();
        h.sort();
        assert_eq!(a, h, "mcp-tools.json and this server's handlers must name the same tools");
    }

    #[test]
    fn long_results_are_cut_on_a_character_boundary_and_say_so() {
        let text = "é".repeat(RESULT_MAX);
        let out = cut(text, RESULT_MAX);
        assert!(out.len() <= RESULT_MAX);
        assert!(out.contains("[cut: "));
        assert_eq!(cut("short".into(), RESULT_MAX), "short");
    }

    #[test]
    fn a_transcript_comes_back_as_text_with_where_to_go_on() {
        use base64::Engine as _;
        let data = base64::engine::general_purpose::STANDARD.encode("{\"type\":\"user\"}\n");
        let a = transcript_answer(json!({"data": data, "offset": 10, "next": 26, "size": 100}));
        assert!(a.text.starts_with("{\"type\":\"user\"}\n"));
        assert!(a.text.contains("continue with offset 26"));
        assert!(a.data.get("data").is_none());
        assert_eq!(a.data["text"], "{\"type\":\"user\"}\n");
    }

    #[test]
    fn initialize_answers_in_the_version_asked_when_it_can() {
        assert_eq!(initialize(&json!({"protocolVersion": "2025-06-18"}))["protocolVersion"], "2025-06-18");
        let v = initialize(&json!({"protocolVersion": "2099-01-01"}));
        assert_eq!(v["protocolVersion"], mcp::PROTOCOL_VERSIONS[0]);
        assert_eq!(v["serverInfo"]["name"], "fleetlayer");
        assert!(v["capabilities"]["tools"].is_object());
    }
}
