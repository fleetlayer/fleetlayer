//! `fleetlayer-machines serve --caller <who>`: the MCP server the provisioner's node shares as the machines tool, one
//! process per connection. Each tool call becomes one request on the provisioner's socket, with the caller the
//! control plane recorded for the connection and the ID of the call it allowed (`_meta["fleetlayer.dev/call"]`, which
//! the node's gate sets and strips from anything a caller sends), never anything the caller says about itself.
//!
//! Tools: `profiles`, `create {profile, reason, lifetime?, wait?}`, `list`, `show {name}`, `pause {name, wait?}`,
//! `pause-force {name, acceptLeftoverSecrets?, wait?}`, `resume {name, reason, lifetime?, wait?}`, `extend {name, for}` and `destroy
//! {name, keepSnapshot?, force?, wait?}`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

/// Where the node's gate puts the allowed call's ID.
pub const CALL_META: &str = "fleetlayer.dev/call";

pub const TOOLS: [&str; 10] =
    ["profiles", "create", "list", "show", "pause", "pause-force", "resume", "extend", "destroy", "wake"];

/// Send one request to the provisioner's socket; `on_progress` gets each progress line.
pub async fn ask(
    socket: &Path,
    op: &str,
    caller: Option<&str>,
    call: Option<&str>,
    args: Value,
    mut on_progress: impl FnMut(&str),
) -> anyhow::Result<Value> {
    let stream = tokio::net::UnixStream::connect(socket).await.map_err(|e| {
        anyhow::anyhow!(
            "can't reach the machines provisioner at {} ({e}): is its plugin running here?",
            socket.display()
        )
    })?;
    let (r, mut w) = stream.into_split();
    let req = json!({"op": op, "caller": caller, "call": call, "args": args});
    w.write_all((req.to_string() + "\n").as_bytes()).await?;
    let mut lines = BufReader::new(r).lines();
    let _keep = w;
    while let Some(line) = lines.next_line().await? {
        let v: Value = serde_json::from_str(&line)?;
        if let Some(p) = v["progress"].as_str() {
            on_progress(p);
            continue;
        }
        if let Some(e) = v["error"].as_str() {
            anyhow::bail!("{e}");
        }
        return Ok(v["result"].clone());
    }
    anyhow::bail!("the machines provisioner closed the connection without an answer")
}

fn tools() -> Value {
    let name = json!({"type": "string", "description": "The machine's name (its node's name)."});
    let wait = json!({"type": "boolean", "description": "Answer once it's done, with its progress on the way."});
    json!({"tools": [
        {"name": "profiles", "description": "The kinds of machine this provisioner makes, how many of each are in use, and the month's limit.",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "create", "description": "Rent a machine of a profile: a box with a Fleetlayer node on it, owned by the profile's team and shared with you. Pauses itself at the end of its lifetime.",
         "inputSchema": {"type": "object", "properties": {
            "profile": {"type": "string"},
            "reason": {"type": "string", "description": "What it's for, in one line."},
            "lifetime": {"type": "string", "description": "How long before it pauses: 2h (at most the profile's max_lifetime)."},
            "wait": wait}, "required": ["profile", "reason"]}},
        {"name": "list", "description": "Every machine, its state, and what it costs.", "inputSchema": {"type": "object", "properties": {}}},
        {"name": "show", "description": "One machine and its steps.", "inputSchema": {"type": "object", "properties": {"name": name}, "required": ["name"]}},
        {"name": "pause", "description": "Drain a machine (its sessions asked to move or close), snapshot it and delete its server: it then costs only its snapshot. A session still there after the drain, or delivered secrets left in files on it, stops the pause.",
         "inputSchema": {"type": "object", "properties": {"name": name, "reason": {"type": "string"}, "wait": wait}, "required": ["name"]}},
        {"name": "pause-force", "description": "Pause a machine even with sessions still on it after the drain, and with acceptLeftoverSecrets even when delivered secrets are left in files (its snapshot keeps them).",
         "inputSchema": {"type": "object", "properties": {"name": name,
            "acceptLeftoverSecrets": {"type": "boolean"}, "reason": {"type": "string"}, "wait": wait}, "required": ["name"]}},
        {"name": "resume", "description": "Bring a paused machine back from its snapshot, as the same node.",
         "inputSchema": {"type": "object", "properties": {"name": name, "reason": {"type": "string"},
            "lifetime": {"type": "string"}, "wait": wait}, "required": ["name", "reason"]}},
        {"name": "extend", "description": "Keep a machine longer before it pauses (up to its profile's max_lifetime from its start).",
         "inputSchema": {"type": "object", "properties": {"name": name, "for": {"type": "string", "description": "2h"}}, "required": ["name", "for"]}},
        {"name": "destroy", "description": "Delete a machine's server, its snapshot and its node.",
         "inputSchema": {"type": "object", "properties": {"name": name, "keepSnapshot": {"type": "boolean"},
            "force": {"type": "boolean"}, "wait": wait}, "required": ["name"]}},
        {"name": "wake", "description": "The provisioner's own call, refused for anyone else: make the machine for a lease kind people have waited for (a profile with wake:).",
         "inputSchema": {"type": "object", "properties": {"profile": {"type": "string"}, "kind": {"type": "string"},
            "reason": {"type": "string"}}, "required": ["profile", "kind", "reason"]}}
    ]})
}

/// Serve MCP on stdio until the caller closes it.
pub async fn run(socket: PathBuf, caller: String) -> anyhow::Result<()> {
    serve_on(socket, caller, tokio::io::stdin(), tokio::io::stdout()).await;
    std::process::exit(0)
}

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
    let mut lines = BufReader::new(input).lines();
    let mut tasks = vec![];
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
        let method = msg["method"].as_str().unwrap_or("").to_string();
        let Some(id) = msg.get("id").cloned().filter(|_| !method.is_empty()) else { continue };
        let reply = |result: Value| json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string();
        match method.as_str() {
            "initialize" => {
                let version = msg["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18").to_string();
                let _ = tx.send(reply(json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "fleetlayer-machines", "version": env!("CARGO_PKG_VERSION")},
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
                tasks.push(tokio::spawn(async move {
                    let name = msg["params"]["name"].as_str().unwrap_or("").to_string();
                    let args = msg["params"]["arguments"].clone();
                    let call = msg["params"]["_meta"][CALL_META].as_str().map(str::to_string);
                    let token = msg["params"]["_meta"]["progressToken"].clone();
                    let mut n = 0u64;
                    let ptx = tx.clone();
                    let out = if TOOLS.contains(&name.as_str()) {
                        ask(&socket, &name, Some(&caller), call.as_deref(), args, |p| {
                            n += 1;
                            if !token.is_null() {
                                let note = json!({"jsonrpc": "2.0", "method": "notifications/progress",
                                    "params": {"progressToken": token, "progress": n, "message": p}});
                                let _ = ptx.send(note.to_string());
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
                }));
            }
            other => {
                let err = json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("unknown method {other}")}});
                let _ = tx.send(err.to_string());
            }
        }
    }
    // The caller is gone: what it started carries on at the provisioner.
    for t in tasks {
        let _ = t.await;
    }
    drop(tx);
    let _ = writer.await;
}

/// `list` for a person or an agent to read; `fleetlayer machines list` prints the same.
pub fn list_text(v: &Value) -> String {
    use std::fmt::Write;
    let mut o = String::new();
    let machines = v["machines"].as_array().cloned().unwrap_or_default();
    if machines.is_empty() {
        let _ = writeln!(o, "No machines.");
    }
    for m in &machines {
        let state = m["state"].as_str().unwrap_or("?");
        let step = m["step"].as_str().filter(|s| !s.is_empty()).map(|s| format!(" ({s})")).unwrap_or_default();
        let until = match state {
            "ready" => format!(", pauses at {}", m["lifetimeEndsAt"].as_str().unwrap_or("?")),
            "paused" => format!(", snapshot {:.1} GB", m["snapshotGb"].as_f64().unwrap_or(0.0)),
            _ => String::new(),
        };
        let _ = writeln!(
            o,
            "{} [{}] {state}{step}: {} in {}, {:.2} {} so far{until}; for {}: {}",
            m["name"].as_str().unwrap_or("?"),
            m["profile"].as_str().unwrap_or("?"),
            m["type"].as_str().unwrap_or("?"),
            m["location"].as_str().unwrap_or("?"),
            m["costSoFar"].as_f64().unwrap_or(0.0),
            m["currency"].as_str().unwrap_or(""),
            m["requestedBy"].as_str().unwrap_or("the provisioner"),
            m["reason"].as_str().unwrap_or("")
        );
        if let Some(p) = m["problem"].as_str() {
            let _ = writeln!(o, "  problem: {p}");
        }
    }
    let month = &v["month"];
    for a in month["accounts"].as_array().into_iter().flatten() {
        let _ = writeln!(
            o,
            "This month on {}: {:.2} spent, {:.2} if everything running runs out its lifetime; limit {:.2} {}",
            a["account"].as_str().unwrap_or("?"),
            a["spent"].as_f64().unwrap_or(0.0),
            a["projected"].as_f64().unwrap_or(0.0),
            month["limit"].as_f64().unwrap_or(0.0),
            month["currency"].as_str().unwrap_or("")
        );
    }
    for u in v["unknown"].as_array().into_iter().flatten() {
        let _ = writeln!(o, "At the provider with no record here (left alone): {}", u.as_str().unwrap_or("?"));
    }
    let left = v["leftovers"].as_array().cloned().unwrap_or_default();
    if !left.is_empty() {
        let _ = writeln!(
            o,
            "Leftovers no machine uses (fleetlayer-machines cleanup removes them; snapshots only when named):"
        );
        for l in &left {
            let _ = writeln!(
                o,
                "  {} {} {}",
                l["kind"].as_str().unwrap_or("?"),
                l["id"].as_str().unwrap_or("?"),
                l["account"].as_str().unwrap_or("")
            );
        }
    }
    o
}
