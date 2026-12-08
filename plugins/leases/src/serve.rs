//! `fleetlayer-leases serve --caller <who>`: the MCP server the authority's node shares as a tool, one process per
//! connection. Each tool call becomes one request on the authority's socket, with the caller the control plane
//! recorded for the connection (never anything the caller says), and the authority's progress lines become MCP
//! progress notifications. The connection closing ends what it kept (a wait, a hold).
//!
//! Tools: `acquire {kind, reason, payload?, wait?, ttl?, idle?, tie?, pid?, requestKey?}`, `release {id}`, `list {kind?, all?}`,
//! `show {id}`, `check {id, fence}`, `wait {id}`, `hold {id}`, `kind {kind, down, reason?}`, and for a kind's applier
//! `values {kind, field, values}` and `applied {id, ok, reason?}`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

/// The `_meta` key of an acquire's or wait's progress notifications that says where each request it waits on stands.
pub const LEASES_META: &str = "fleetlayer.dev/leases";

/// Send one request to the authority's socket; `on_progress` gets each progress line. The answer's `result`, or its
/// `error` as an error.
pub async fn ask(
    socket: &Path,
    op: &str,
    caller: Option<&str>,
    args: Value,
    mut on_progress: impl FnMut(&str),
) -> anyhow::Result<Value> {
    ask_with(socket, op, caller, args, |p, _| on_progress(p)).await
}

/// [`ask`], with where each request a wait waits on stands (`[{id, kind, phase, position}]`) beside each progress
/// line.
pub async fn ask_with(
    socket: &Path,
    op: &str,
    caller: Option<&str>,
    args: Value,
    mut on_progress: impl FnMut(&str, &Value),
) -> anyhow::Result<Value> {
    let stream = tokio::net::UnixStream::connect(socket).await.map_err(|e| {
        anyhow::anyhow!("can't reach the leases authority at {} ({e}): is its plugin running here?", socket.display())
    })?;
    let (r, mut w) = stream.into_split();
    let req = json!({"op": op, "caller": caller, "args": args});
    w.write_all((req.to_string() + "\n").as_bytes()).await?;
    let mut lines = BufReader::new(r).lines();
    // Keep the writing half open: closing it tells the authority this caller went away.
    let _keep = w;
    while let Some(line) = lines.next_line().await? {
        let v: Value = serde_json::from_str(&line)?;
        if let Some(p) = v["progress"].as_str() {
            on_progress(p, &v["leases"]);
            continue;
        }
        if let Some(e) = v["error"].as_str() {
            anyhow::bail!("{e}");
        }
        return Ok(v["result"].clone());
    }
    anyhow::bail!("the leases authority closed the connection without an answer")
}

/// Whether a tool name is one this server lists: every listed tool goes to the authority, so the list and the
/// dispatch can't drift apart (`values` and `applied` were listed but answered "no tool called", sc-10264).
fn served(name: &str) -> bool {
    tools()["tools"].as_array().is_some_and(|t| t.iter().any(|t| t["name"] == name))
}

fn tools() -> Value {
    let id = json!({"type": "object", "properties": {"id": {"type": "integer"}}, "required": ["id"]});
    json!({"tools": [
        {
            "name": "acquire",
            "description": "Take a lease of a kind (a build slot, an approved claim). Answers with the lease once it's held, \
                or asking (waiting for approval), or an error when every slot is held and wait is false.",
            "inputSchema": {"type": "object", "properties": {
                "kind": {"type": "string", "description": "The kind of lease (`list` shows them)."},
                "reason": {"type": "string", "description": "What it's for, in one line."},
                "payload": {"type": "object", "description": "What exactly is claimed, for kinds that take one."},
                "wait": {"type": "boolean", "description": "Wait in line (and for approval) until it's held."},
                "or": {"type": "array", "items": {"type": "string"}, "description": "Other kinds that would do as well: the first that can start (with wait, whichever starts first); the rest are withdrawn."},
                "ttl": {"type": "string", "description": "Its limit: 30m, 2h (at most the kind's max_ttl)."},
                "idle": {"type": "string", "description": "A session holder idle this long loses it."},
                "tie": {"type": "string", "enum": ["session", "process"]},
                "pid": {"type": "integer", "description": "The process it's tied to, on the caller's machine."},
                "requestKey": {"type": "string", "description": "A key the caller keeps across its own retries of this request: asking again with it gets the same lease, still in its place in line."}
            }, "required": ["kind", "reason"]}
        },
        {"name": "release", "description": "End a lease of yours.", "inputSchema": id},
        {
            "name": "list",
            "description": "Every kind, who holds and who waits, and the leases that ended lately.",
            "inputSchema": {"type": "object", "properties": {"kind": {"type": "string"}, "all": {"type": "boolean"}}}
        },
        {"name": "show", "description": "One lease, or how it ended.", "inputSchema": id},
        {
            "name": "check",
            "description": "Whether a lease still holds with this fencing number (its `fence`): `current` true, or false and \
                why. Check before a write a lease guards, and carry the number with the write.",
            "inputSchema": {"type": "object", "required": ["id", "fence"],
                "properties": {"id": {"type": "integer"}, "fence": {"type": "integer"}}}
        },
        {"name": "wait", "description": "Wait until a lease of yours that asks or waits is held.", "inputSchema": id},
        {
            "name": "hold",
            "description": "Keep a process-tied lease of yours while this call runs; answers when the lease ends.",
            "inputSchema": id
        },
        {
            "name": "kind",
            "description": "Mark a kind down (it starts no lease until it's up again: its machine is paused or away) or up. \
                Leases it holds run on. Decided by the access policy as write on service:leases/kind/<kind>.",
            "inputSchema": {"type": "object", "properties": {
                "kind": {"type": "string"},
                "down": {"type": "boolean", "description": "true: down; false: up."},
                "reason": {"type": "string", "description": "Why, in one line (for down)."}
            }, "required": ["kind", "down"]}
        },
        {
            "name": "turns",
            "description": "Let a machine's heavy builds take turns (on: true), one at a time, as a one-slot kind named \
                after the machine, or stop that (on: false). Sessions working there are told how to take a turn. \
                Decided by the access policy as write on service:leases/kind/<machine>.",
            "inputSchema": {"type": "object", "properties": {
                "machine": {"type": "string", "description": "The machine's node name."},
                "on": {"type": "boolean"}
            }, "required": ["machine", "on"]}
        },
        {
            "name": "values",
            "description": "For the service that applies a kind's leases (its `applier:`): the values it takes for one \
                payload field. From then on a request naming another is refused before anyone is asked to approve it.",
            "inputSchema": {"type": "object", "properties": {
                "kind": {"type": "string"},
                "field": {"type": "string"},
                "values": {"type": "array", "items": {"type": "string"}}
            }, "required": ["kind", "field", "values"]}
        },
        {
            "name": "applied",
            "description": "For the service that applies a kind's leases: whether it applied a held lease. ok false ends \
                the lease with the reason, and its holder is told.",
            "inputSchema": {"type": "object", "properties": {
                "id": {"type": "integer"},
                "ok": {"type": "boolean"},
                "reason": {"type": "string", "description": "Why it couldn't be applied, in one line."}
            }, "required": ["id", "ok"]}
        }
    ]})
}

/// Serve MCP on stdio until the caller closes it.
pub async fn run(socket: PathBuf, caller: String) -> anyhow::Result<()> {
    serve_on(socket, caller, tokio::io::stdin(), tokio::io::stdout()).await;
    // The caller is gone: every open call's socket closes with this process, which ends what it kept.
    std::process::exit(0)
}

/// Serve MCP on `input` and `output` until the input ends.
pub async fn serve_on<R, W>(socket: PathBuf, caller: String, input: R, mut out: W)
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let writer = tokio::spawn(async move {
        while let Some(line) = rx.recv().await {
            if out.write_all((line + "\n").as_bytes()).await.is_err() || out.flush().await.is_err() {
                break;
            }
        }
    });
    let socket = Arc::new(socket);
    let caller = Arc::new(caller);
    // The calls under way, by request ID: a cancellation (the caller's connection ended while the node keeps this
    // server for it to come back) stops one, which closes its socket and ends what it kept (a wait, a hold).
    let running: Arc<std::sync::Mutex<std::collections::HashMap<String, tokio::task::AbortHandle>>> = Arc::default();
    let mut lines = BufReader::new(input).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
        if msg["method"] == "notifications/cancelled" {
            let key = msg["params"]["requestId"].to_string();
            if let Some(h) = running.lock().unwrap_or_else(|e| e.into_inner()).remove(&key) {
                h.abort();
            }
            continue;
        }
        let id = msg.get("id").cloned();
        let method = msg["method"].as_str().unwrap_or("").to_string();
        let Some(id) = id.filter(|_| !method.is_empty()) else { continue }; // a notification or a response
        let reply = |result: Value| json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string();
        match method.as_str() {
            "initialize" => {
                let version = msg["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18").to_string();
                let _ = tx.send(reply(json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "fleetlayer-leases", "version": env!("CARGO_PKG_VERSION")},
                })));
            }
            "ping" => {
                let _ = tx.send(reply(json!({})));
            }
            "tools/list" => {
                let _ = tx.send(reply(tools()));
            }
            "tools/call" => {
                let (tx, socket, caller) = (tx.clone(), socket.clone(), caller.clone());
                let key = id.to_string();
                let (done_key, done_running) = (key.clone(), running.clone());
                let task = tokio::spawn(async move {
                    let name = msg["params"]["name"].as_str().unwrap_or("").to_string();
                    let args = msg["params"]["arguments"].clone();
                    let token = msg["params"]["_meta"]["progressToken"].clone();
                    let mut n = 0u64;
                    let progress_tx = tx.clone();
                    let out = if served(&name) {
                        ask_with(&socket, &name, Some(&caller), args, |p, leases| {
                            n += 1;
                            if !token.is_null() {
                                // Where the requests stand rides in `_meta`, for a caller that follows one by its ID.
                                let note = json!({"jsonrpc": "2.0", "method": "notifications/progress",
                                    "params": {"progressToken": token, "progress": n, "message": p,
                                        "_meta": {LEASES_META: leases}}});
                                let _ = progress_tx.send(note.to_string());
                            }
                        })
                        .await
                    } else {
                        Err(anyhow::anyhow!("no tool called {name}"))
                    };
                    let result = match out {
                        Ok(v) => json!({"content": [{"type": "text", "text": v.to_string()}], "structuredContent": v}),
                        Err(e) => json!({"content": [{"type": "text", "text": e.to_string()}], "isError": true}),
                    };
                    let _ = tx.send(json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string());
                    done_running.lock().unwrap_or_else(|e| e.into_inner()).remove(&done_key);
                });
                running.lock().unwrap_or_else(|e| e.into_inner()).insert(key, task.abort_handle());
            }
            other => {
                let err = json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("unknown method {other}")}});
                let _ = tx.send(err.to_string());
            }
        }
    }
    drop(tx);
    for (_, h) in running.lock().unwrap_or_else(|e| e.into_inner()).drain() {
        h.abort();
    }
    writer.abort();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_tool_is_served() {
        let names: Vec<String> =
            tools()["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
        for n in ["acquire", "release", "list", "show", "check", "wait", "hold", "kind", "turns", "values", "applied"] {
            assert!(names.iter().any(|x| x == n), "{n} is listed");
            assert!(served(n), "{n} is served");
        }
        assert!(!served("nope"));
    }

    /// A call the caller cancels (its connection ended while the node keeps this server) stops: its connection to the
    /// authority closes, which ends what it kept (a wait in line, a hold). Other calls carry on (sc-8800).
    #[tokio::test]
    async fn a_cancelled_call_lets_go_of_the_authority() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("authority.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        // The authority: takes each call and never answers; says when a caller's connection closes.
        let (closed_tx, mut closed_rx) = mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            loop {
                let Ok((s, _)) = listener.accept().await else { return };
                let closed_tx = closed_tx.clone();
                tokio::spawn(async move {
                    let mut lines = BufReader::new(s).lines();
                    let first = lines.next_line().await.ok().flatten().unwrap_or_default();
                    let op = serde_json::from_str::<Value>(&first)
                        .map(|v| v["args"]["kind"].to_string())
                        .unwrap_or_default();
                    while let Ok(Some(_)) = lines.next_line().await {}
                    let _ = closed_tx.send(op);
                });
            }
        });
        let (mut caller_side, server_side) = tokio::io::duplex(1 << 16);
        let (r, w) = tokio::io::split(server_side);
        tokio::spawn(serve_on(socket, "ci@agents".into(), r, w));
        let call = |id: u32, kind: &str| {
            format!(
                "{}\n",
                json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
                    "params": {"name": "acquire", "arguments": {"kind": kind, "reason": "x", "wait": true}}})
            )
        };
        caller_side.write_all(call(1, "first").as_bytes()).await.unwrap();
        caller_side.write_all(call(2, "second").as_bytes()).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let cancel = json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 1}});
        caller_side.write_all(format!("{cancel}\n").as_bytes()).await.unwrap();
        let gone = tokio::time::timeout(std::time::Duration::from_secs(5), closed_rx.recv()).await.unwrap().unwrap();
        assert_eq!(gone, "\"first\"", "the cancelled call let go");
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(500), closed_rx.recv()).await.is_err(),
            "the other call still waits"
        );
        // The caller leaving ends the rest.
        drop(caller_side);
        let gone = tokio::time::timeout(std::time::Duration::from_secs(5), closed_rx.recv()).await.unwrap().unwrap();
        assert_eq!(gone, "\"second\"");
    }
}
