//! The two halves of a plugin that shares a tool with one authority behind it (`presence`, `questions`): the MCP server
//! the node runs for each caller (`<plugin> serve --caller <who>`), and the line-per-request socket it relays each tool
//! call to. The caller is the one the control plane recorded for the connection, never anything the caller says.

use std::future::Future;
use std::path::Path;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

/// One request on an authority's socket (`{op, caller, args}` and a line back with `result` or `error`). `what` names
/// the authority in errors ("the presence authority").
pub async fn ask(socket: &Path, what: &str, op: &str, caller: Option<&str>, args: Value) -> Result<Value, String> {
    let stream = tokio::net::UnixStream::connect(socket)
        .await
        .map_err(|e| format!("can't reach {what} at {} ({e}): is its plugin running here?", socket.display()))?;
    let (r, mut w) = stream.into_split();
    let line = json!({"op": op, "caller": caller, "args": args}).to_string() + "\n";
    w.write_all(line.as_bytes()).await.map_err(|e| e.to_string())?;
    let mut lines = BufReader::new(r).lines();
    let line =
        lines.next_line().await.map_err(|e| e.to_string())?.ok_or_else(|| format!("{what} closed the connection"))?;
    let v: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
    match v["error"].as_str() {
        Some(e) => Err(e.to_string()),
        None => Ok(v["result"].clone()),
    }
}

/// Serve MCP on stdio until the caller closes it: `tools` is the `tools/list` answer, and `call(name, arguments)`
/// answers each `tools/call` (an Err is a tool error the caller reads).
pub async fn serve_mcp<F, Fut>(server: &str, tools: Value, call: F)
where
    F: Fn(String, Value) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    serve_mcp_on(tokio::io::stdin(), tokio::io::stdout(), server, tools, call).await;
}

/// [`serve_mcp`] on any reader and writer.
pub async fn serve_mcp_on<R, W, F, Fut>(input: R, mut out: W, server: &str, tools: Value, call: F)
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
    F: Fn(String, Value) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    let mut lines = BufReader::new(input).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
        let method = msg["method"].as_str().unwrap_or("").to_string();
        let Some(id) = msg.get("id").cloned().filter(|_| !method.is_empty()) else { continue };
        let result = match method.as_str() {
            "initialize" => Ok(json!({
                "protocolVersion": msg["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": server, "version": env!("CARGO_PKG_VERSION")},
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(tools.clone()),
            "tools/call" => {
                let name = msg["params"]["name"].as_str().unwrap_or("").to_string();
                Ok(match call(name, msg["params"]["arguments"].clone()).await {
                    Ok(v) => json!({"content": [{"type": "text", "text": v.to_string()}], "structuredContent": v}),
                    Err(e) => json!({"content": [{"type": "text", "text": e}], "isError": true}),
                })
            }
            other => Err(json!({"code": -32601, "message": format!("unknown method {other}")})),
        };
        let reply = match result {
            Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
            Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": e}),
        };
        if out.write_all((reply.to_string() + "\n").as_bytes()).await.is_err() || out.flush().await.is_err() {
            break;
        }
    }
}
