//! The plugin's local socket, `<state dir>/post.sock` (mode 600, in a mode-700 folder): how the MCP server the node
//! starts for each agent connection reaches Slack through the plugin, which holds the bot token. One JSON object per
//! line each way:
//!
//! - `{"op": "channels"}` → `{"ok": [channel...]}`
//! - `{"op": "post", "channel", "text", "thread"?}` → `{"ok": {"channel", "ts", "link"}}`
//! - `{"op": "history", "channel", "limit"?}` → `{"ok": [message...]}`
//! - `{"op": "thread", "channel", "ts", "limit"?}` → `{"ok": [message...]}`
//!
//! Anything wrong is `{"error": "<a sentence>"}`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

use crate::bot::Shared;

/// The most one request line may be.
const MAX_LINE: usize = 64 * 1024;

pub fn path(dir: &Path) -> PathBuf {
    dir.join("post.sock")
}

/// Listen until the plugin stops. Refuses to listen in a folder others can enter: the socket's own mode is set only
/// after it's bound, and the folder is what keeps other users out in between.
pub async fn serve(shared: Arc<Shared>) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&shared.dir)?.permissions().mode();
        if mode & 0o077 != 0 {
            return Err(std::io::Error::other(format!(
                "{} can be entered by other users (mode {:o}): chmod 700 it",
                shared.dir.display(),
                mode & 0o777
            )));
        }
    }
    let path = path(&shared.dir);
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    loop {
        let (stream, _) = listener.accept().await?;
        let shared = shared.clone();
        tokio::spawn(async move {
            let (r, mut w) = stream.into_split();
            let mut reader = BufReader::new(r);
            loop {
                // At most MAX_LINE bytes are read for one request, so a line that never ends can't fill memory.
                let mut buf = Vec::new();
                let n = match (&mut reader).take(MAX_LINE as u64 + 1).read_until(b'\n', &mut buf).await {
                    Ok(n) => n,
                    Err(_) => return,
                };
                if n == 0 {
                    return;
                }
                let answer = if buf.len() > MAX_LINE {
                    json!({"error": "the request is too long"})
                } else {
                    match serde_json::from_slice::<Value>(&buf) {
                        Ok(req) => match handle(&shared, &req).await {
                            Ok(v) => json!({"ok": v}),
                            Err(e) => json!({"error": e}),
                        },
                        Err(_) => json!({"error": "not JSON"}),
                    }
                };
                if w.write_all(format!("{answer}\n").as_bytes()).await.is_err() {
                    return;
                }
                if buf.len() > MAX_LINE {
                    return;
                }
            }
        });
    }
}

fn text<'a>(req: &'a Value, key: &str) -> Result<&'a str, String> {
    req[key].as_str().ok_or_else(|| format!("{key} is missing"))
}

async fn handle(shared: &Shared, req: &Value) -> Result<Value, String> {
    let limit = || u32::try_from(crate::mcp::limit_arg(&req["limit"])?).map_err(|e| e.to_string());
    match req["op"].as_str().unwrap_or_default() {
        "channels" => Ok(Value::Array(shared.list().await)),
        "post" => {
            let thread = req["thread"].as_str().filter(|s| !s.is_empty());
            shared.post(text(req, "channel")?, text(req, "text")?, thread).await
        }
        "history" => Ok(Value::Array(shared.history(text(req, "channel")?, limit()?).await?)),
        "thread" => Ok(Value::Array(shared.thread(text(req, "channel")?, text(req, "ts")?, limit()?).await?)),
        other => Err(format!("unknown op {other:?}")),
    }
}

/// Ask the plugin one thing (the MCP server's side).
pub async fn ask(dir: &Path, req: &Value) -> Result<Value, String> {
    let path = path(dir);
    let stream = UnixStream::connect(&path).await.map_err(|e| {
        format!("can't reach the Slack plugin at {} ({e}): is it running on this node, as this user?", path.display())
    })?;
    let (r, mut w) = stream.into_split();
    w.write_all(format!("{req}\n").as_bytes()).await.map_err(|e| e.to_string())?;
    let mut line = String::new();
    let read = tokio::time::timeout(std::time::Duration::from_secs(60), BufReader::new(r).read_line(&mut line)).await;
    match read {
        Ok(Ok(n)) if n > 0 => {}
        Ok(Ok(_)) => return Err("the Slack plugin closed the connection".into()),
        Ok(Err(e)) => return Err(e.to_string()),
        Err(_) => return Err("the Slack plugin didn't answer within 60s".into()),
    }
    let v: Value = serde_json::from_str(&line).map_err(|_| "the Slack plugin's answer isn't JSON".to_string())?;
    match v.get("error").and_then(Value::as_str) {
        Some(e) => Err(e.to_string()),
        None => Ok(v["ok"].clone()),
    }
}
