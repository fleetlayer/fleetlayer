//! 'Ask each time' references: items a role may read only when the person approves each run, with the reason shown.
//!
//! The source's node shares one MCP tool, `reveal`, behind the MCP gate (`check_calls: true`), with the call named by
//! its set of references (`call_targets: {reveal: ["/set"]}`), so `fleetlayer secrets run --why` asks for a whole run
//! in one request: the person sees who asks (the caller the control plane recorded), every reference, the command and
//! the reason, and approves or refuses it once, on their phone, their Mac or the dashboard.
//!
//! The node runs `fleetlayer-1password reveal --caller {caller}` for each connection: a small MCP server that passes
//! the call to the source's own process over a socket in its state folder (this Unix user's only). The source checks
//! the caller's node holds an `ask` grant for every reference, reads them with its service-account token, seals them
//! to the caller's node key (`_fleetlayer.dev/sync/seal`, pinned as for bundles) and logs the delivery (references,
//! caller, reason, command; never values). Values cross the control plane only as ciphertext.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use fleetlayer_plugin::Peer;
use fleetlayer_protocol::ext::{self, SyncItem, SyncSeal};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::op::{self, Op, OpError, Reference};

/// The MCP tool's name.
pub const TOOL: &str = "reveal";
/// The most references one run may ask for.
const MAX_REFS: usize = 50;
/// The longest reason.
const MAX_WHY: usize = 500;
/// The longest command, all its arguments together.
const MAX_COMMAND: usize = 4000;

/// The socket the source listens on, in its state folder.
pub fn socket_path(home: &Path) -> PathBuf {
    home.join(".local/state/fleetlayer/1password/reveal.sock")
}

/// The SHA-256 (hex) of a set of references, sorted and one per line: what the person approves a run by. The CLI
/// computes the same (`fleetlayer secrets run`).
pub fn reference_set(refs: &[String]) -> String {
    let mut sorted = refs.to_vec();
    sorted.sort();
    sorted.dedup();
    hex::encode(Sha256::digest(sorted.join("\n").as_bytes()))
}

/// One call's arguments.
#[derive(Debug, Clone, Deserialize)]
pub struct Ask {
    pub refs: Vec<String>,
    pub set: String,
    pub why: String,
    pub command: Vec<String>,
    #[serde(default)]
    pub cwd: Option<String>,
}

fn plain(s: &str) -> bool {
    !s.chars().any(|c| c.is_control() || fleetlayer_protocol::plain::is_hidden(c))
}

/// The caller's node, when `caller` (`<tab>@<node>`, as the control plane recorded it) may have every reference in
/// `ask`, or why not.
pub fn check(ask: &Ask, caller: &str, asks: &BTreeMap<String, BTreeSet<String>>) -> Result<String, String> {
    let node = caller.rsplit_once('@').map(|(_, n)| n).filter(|n| !n.is_empty()).ok_or("no caller")?;
    if ask.refs.is_empty() || ask.refs.len() > MAX_REFS {
        return Err(format!("ask for 1 to {MAX_REFS} references"));
    }
    for r in &ask.refs {
        Reference::parse(r)?;
    }
    if reference_set(&ask.refs) != ask.set {
        return Err("set isn't the SHA-256 of these references (sorted, one per line)".into());
    }
    let why = ask.why.trim();
    if why.is_empty() || why.chars().count() > MAX_WHY || !plain(why) {
        return Err(format!("say why in one line of up to {MAX_WHY} characters"));
    }
    if ask.command.is_empty()
        || ask.command.iter().map(String::len).sum::<usize>() > MAX_COMMAND
        || !ask.command.iter().all(|a| plain(a))
    {
        return Err(format!("name the command it runs (up to {MAX_COMMAND} characters, no control characters)"));
    }
    let granted = asks.get(node);
    let refused: Vec<&String> = ask.refs.iter().filter(|r| !granted.is_some_and(|g| g.contains(*r))).collect();
    if !refused.is_empty() {
        return Err(format!(
            "{node} isn't granted {} as 'ask each time' (the source's roles decide; `fleetlayer secrets grants` shows them)",
            refused.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
        ));
    }
    Ok(node.to_string())
}

/// Read each reference with whichever token's account has it.
async fn read_all(op: &Op, tokens: &[String], refs: &[String]) -> Result<Vec<(String, String)>, String> {
    let mut out = vec![];
    for r in refs {
        let mut last = None;
        let mut value = None;
        for t in tokens {
            match op.read(t, r).await {
                Ok(v) => {
                    value = Some(v);
                    break;
                }
                Err(OpError::NotFound(e)) => last = Some(e),
                Err(OpError::Failed(e)) => return Err(e),
            }
        }
        match value {
            Some(v) => out.push((r.clone(), v)),
            None => return Err(last.unwrap_or_else(|| format!("{r}: no token can be read now"))),
        }
    }
    Ok(out)
}

/// What the source knows to answer a reveal.
pub struct Source {
    pub home: PathBuf,
    pub op: Op,
    pub token_files: Vec<PathBuf>,
    /// Each node's 'ask each time' references.
    pub asks: BTreeMap<String, BTreeSet<String>>,
    /// Each node's references it may have typed into a matching page (`fill` and `ask` grants).
    pub fills: BTreeMap<String, BTreeSet<String>>,
    /// The browser hosts that may receive a value to type for an agent.
    pub fill_hosts: BTreeSet<String>,
}

impl Source {
    /// Answer one call of `tool` from `caller`.
    pub async fn answer_tool(&self, peer: &Peer, caller: &str, tool: &str, args: &Value) -> Value {
        match tool {
            crate::fill::TOOL => self.answer_fill(peer, caller, args).await,
            _ => self.answer(peer, caller, args).await,
        }
    }

    /// Answer one `fill` call from a browser host: `{sealed, ref, node}` or `{error}`.
    pub async fn answer_fill(&self, peer: &Peer, caller: &str, args: &Value) -> Value {
        let fill: crate::fill::Fill = match serde_json::from_value(args.clone()) {
            Ok(f) => f,
            Err(e) => return json!({"error": format!("arguments: {e}")}),
        };
        let outcome = self.deliver_fill(peer, caller, &fill).await;
        self.log_fill(caller, &fill, outcome.as_ref().err());
        match outcome {
            Ok((node, sealed)) => json!({"sealed": sealed, "ref": fill.reference, "node": node}),
            Err(e) => json!({"error": e}),
        }
    }

    async fn deliver_fill(
        &self,
        peer: &Peer,
        caller: &str,
        fill: &crate::fill::Fill,
    ) -> Result<(String, String), String> {
        let node = crate::fill::check(fill, caller, &self.fill_hosts, &self.fills)?;
        let tokens: Vec<String> = self.token_files.iter().filter_map(|f| op::read_token(f).ok()).collect();
        if tokens.is_empty() {
            return Err("the source can't read its service-account token now".into());
        }
        let r = Reference::parse(&fill.reference)?;
        // The item's addresses, with whichever token's account has it.
        let mut urls = None;
        let mut last = None;
        for t in &tokens {
            match self.op.item_urls(t, &r.vault, &r.item).await {
                Ok(u) => {
                    urls = Some(u);
                    break;
                }
                Err(OpError::NotFound(e)) => last = Some(e),
                Err(OpError::Failed(e)) => return Err(e),
            }
        }
        let urls =
            urls.ok_or_else(|| last.unwrap_or_else(|| format!("{}: no token can read it now", fill.reference)))?;
        // The item's sites aren't named: the refusal reaches the agent.
        if !crate::fill::origin_matches(&fill.origin, &urls) {
            return Err(format!(
                "{} isn't a site {} is saved for in 1Password{}: it's filled only on those",
                fill.origin,
                fill.reference,
                if urls.is_empty() { " (it has no website)" } else { "" }
            ));
        }
        let values = read_all(&self.op, &tokens, std::slice::from_ref(&fill.reference)).await?;
        let body = json!({"node": node, "readAt": jiff::Timestamp::now(), "caller": caller, "for": fill.for_,
            "origin": fill.origin, "nonce": fill.nonce,
            "secrets": values.iter().map(|(r, v)| json!({"ref": r, "value": v})).collect::<Vec<_>>()});
        let seal = SyncSeal {
            target: node.clone(),
            items: vec![SyncItem::text(crate::ITEM, serde_json::to_string(&body).unwrap_or_default())],
        };
        let r: Value = peer
            .request_within(ext::method::SYNC_SEAL, &seal, Duration::from_secs(30))
            .await
            .map_err(|e| format!("sealing for {node}: {}", e.message))?;
        let sealed = r["sealed"].as_str().ok_or("the node didn't seal it")?.to_string();
        Ok((node, sealed))
    }

    /// Answer one call from `caller`: `{sealed, refs, node}` or `{error}`.
    pub async fn answer(&self, peer: &Peer, caller: &str, args: &Value) -> Value {
        let ask: Ask = match serde_json::from_value(args.clone()) {
            Ok(a) => a,
            Err(e) => return json!({"error": format!("arguments: {e}")}),
        };
        let outcome = self.deliver(peer, caller, &ask).await;
        self.log(caller, &ask, outcome.as_ref().err());
        match outcome {
            Ok((node, sealed)) => json!({"sealed": sealed, "refs": ask.refs, "node": node}),
            Err(e) => json!({"error": e}),
        }
    }

    async fn deliver(&self, peer: &Peer, caller: &str, ask: &Ask) -> Result<(String, String), String> {
        let node = check(ask, caller, &self.asks)?;
        let tokens: Vec<String> = self.token_files.iter().filter_map(|f| op::read_token(f).ok()).collect();
        if tokens.is_empty() {
            return Err("the source can't read its service-account token now".into());
        }
        let values = read_all(&self.op, &tokens, &ask.refs).await?;
        let body = json!({"node": node, "readAt": jiff::Timestamp::now(), "caller": caller,
            "secrets": values.iter().map(|(r, v)| json!({"ref": r, "value": v})).collect::<Vec<_>>()});
        let seal = SyncSeal {
            target: node.clone(),
            items: vec![SyncItem::text(crate::ITEM, serde_json::to_string(&body).unwrap_or_default())],
        };
        let r: Value = peer
            .request_within(ext::method::SYNC_SEAL, &seal, Duration::from_secs(30))
            .await
            .map_err(|e| format!("sealing for {node}: {}", e.message))?;
        let sealed = r["sealed"].as_str().ok_or("the node didn't seal it")?.to_string();
        Ok((node, sealed))
    }

    fn log_fill(&self, caller: &str, fill: &crate::fill::Fill, error: Option<&String>) {
        let line = json!({"at": jiff::Timestamp::now(), "caller": caller, "fill": fill.reference, "for": fill.for_,
            "origin": fill.origin, "why": fill.why, "delivered": error.is_none(), "error": error});
        match error {
            None => tracing::info!(caller, r#for = %fill.for_, origin = %fill.origin, "sent a value to fill"),
            Some(e) => tracing::warn!(caller, r#for = %fill.for_, "refused a fill: {e}"),
        }
        self.append(&line);
    }

    /// One JSON line per call in `reveals.log` (mode 0600): when, who, what, why, and the outcome. Never values.
    fn log(&self, caller: &str, ask: &Ask, error: Option<&String>) {
        let line = json!({"at": jiff::Timestamp::now(), "caller": caller, "refs": ask.refs, "why": ask.why,
            "command": ask.command, "cwd": ask.cwd, "delivered": error.is_none(), "error": error});
        match error {
            None => tracing::info!(caller, refs = ?ask.refs, why = %ask.why, "revealed"),
            Some(e) => tracing::warn!(caller, refs = ?ask.refs, "refused a reveal: {e}"),
        }
        self.append(&line);
    }

    fn append(&self, line: &Value) {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let path = self.home.join(".local/state/fleetlayer/1password/reveals.log");
        let res = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&path)
            .and_then(|mut f| writeln!(f, "{line}"));
        if let Err(e) = res {
            tracing::warn!("writing {}: {e}", path.display());
        }
    }
}

/// Listen on the source's socket. Answers whether it's listening (for the plugin's status).
pub async fn listen(source: Arc<Source>, peer: Peer) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let path = socket_path(&source.home);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    let _ = std::fs::remove_file(&path);
    let listener = tokio::net::UnixListener::bind(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (source, peer) = (source.clone(), peer.clone());
            tokio::spawn(async move {
                let (r, mut w) = stream.into_split();
                let mut line = String::new();
                if BufReader::new(r).read_line(&mut line).await.is_err() {
                    return;
                }
                let req: Value = serde_json::from_str(&line).unwrap_or_default();
                let caller = req["caller"].as_str().unwrap_or_default();
                let tool = req["tool"].as_str().unwrap_or(TOOL);
                let out = source.answer_tool(&peer, caller, tool, &req["args"]).await;
                let _ = w.write_all(format!("{out}\n").as_bytes()).await;
            });
        }
    });
    Ok(())
}

/// The tool as `tools/list` shows it.
fn tool() -> Value {
    json!({
        "name": TOOL,
        "description": "Read 1Password items granted to your role as 'ask each time', once your person approves this \
            run. Use `fleetlayer secrets run --why \"…\" -- <command>`, which calls this for you.",
        "inputSchema": {"type": "object", "required": ["refs", "set", "why", "command"], "properties": {
            "refs": {"type": "array", "items": {"type": "string"}, "description": "op:// references"},
            "set": {"type": "string", "description": "SHA-256 (hex) of the references, sorted, one per line"},
            "why": {"type": "string", "description": "why this run needs them, in one line"},
            "command": {"type": "array", "items": {"type": "string"}, "description": "the command it runs"},
            "cwd": {"type": "string"}}}
    })
}

/// The `fill` tool as `tools/list` shows it: called by a browser host's node, never by an agent.
fn fill_tool() -> Value {
    json!({
        "name": crate::fill::TOOL,
        "description": "For a browser host's node: one field of a 1Password item, sealed to that node, to type into a \
            page for the agent named in `for`, once the person approves. Agents use the browser's \
            browser_fill_secret instead.",
        "inputSchema": {"type": "object", "required": ["ref", "for", "origin", "why", "nonce"], "properties": {
            "ref": {"type": "string", "description": "op:// reference of the one field"},
            "for": {"type": "string", "description": "the agent session it's typed for, <tab>@<node>"},
            "origin": {"type": "string", "description": "the origin of the frame the field is in"},
            "why": {"type": "string", "description": "the agent's reason, in one line"},
            "nonce": {"type": "string", "description": "the node's own hex value for this call, sealed back with the value"}}}
    })
}

/// One MCP message from the caller: the answer to send, if any.
async fn handle(home: &Path, caller: &str, msg: &Value) -> Option<Value> {
    let id = msg.get("id")?.clone();
    let ok = |result: Value| json!({"jsonrpc": "2.0", "id": id, "result": result});
    let text = |t: String, error: bool| json!({"content": [{"type": "text", "text": t}], "isError": error});
    Some(match msg["method"].as_str().unwrap_or_default() {
        "initialize" => ok(json!({
            "protocolVersion": msg["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "fleetlayer-1password", "version": env!("CARGO_PKG_VERSION")}})),
        "ping" => ok(json!({})),
        "tools/list" => ok(json!({"tools": [tool(), fill_tool()]})),
        "tools/call" if msg["params"]["name"] == TOOL || msg["params"]["name"] == crate::fill::TOOL => {
            let req = json!({"caller": caller, "tool": msg["params"]["name"], "args": msg["params"]["arguments"]});
            match ask_source(home, &req).await {
                Ok(v) if v.get("error").is_some() => ok(text(v["error"].as_str().unwrap_or("?").to_string(), true)),
                Ok(v) => ok(text(v.to_string(), false)),
                Err(e) => ok(text(e, true)),
            }
        }
        "tools/call" => ok(text(format!("no tool {}", msg["params"]["name"]), true)),
        m => json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("no method {m}")}}),
    })
}

async fn ask_source(home: &Path, req: &Value) -> Result<Value, String> {
    let path = socket_path(home);
    let stream = tokio::net::UnixStream::connect(&path)
        .await
        .map_err(|e| format!("the 1Password source isn't running here ({}: {e})", path.display()))?;
    let (r, mut w) = stream.into_split();
    w.write_all(format!("{req}\n").as_bytes()).await.map_err(|e| e.to_string())?;
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(120), BufReader::new(r).read_line(&mut line))
        .await
        .map_err(|_| "the 1Password source didn't answer within two minutes".to_string())?
        .map_err(|e| e.to_string())?;
    serde_json::from_str(&line).map_err(|e| format!("the source's answer: {e}"))
}

/// Why this server mustn't answer, when the node in front of it doesn't put every `reveal` call to the person: the
/// tool needs `check_calls: true` and `always_ask: [reveal]`, which the node passes as `FLEETLAYER_ALWAYS_ASK`. Without
/// them a call would reach the source with nobody having approved it.
pub fn ungated(always_ask: Option<&str>) -> Option<String> {
    let gated = always_ask.is_some_and(|v| v.split(',').any(|t| t.trim() == TOOL));
    (!gated).then(|| {
        "this node shares 1Password's reveal without putting each call to the person: its tools: entry needs \
         check_calls: true and always_ask: [reveal] (docs/plugins/1password.md, \"Ask each time\")"
            .to_string()
    })
}

/// Why a call of `tool` mustn't be answered: like [`ungated`], for each tool by name. `fill` needs `always_ask: [fill]`
/// as `reveal` needs its own.
pub fn ungated_tool(always_ask: Option<&str>, tool: &str) -> Option<String> {
    let gated = always_ask.is_some_and(|v| v.split(',').any(|t| t.trim() == tool));
    (!gated).then(|| {
        format!(
            "this node shares 1Password's {tool} without putting each call to the person: its tools: entry needs \
             check_calls: true and {tool} in always_ask (docs/plugins/1password.md)"
        )
    })
}

/// `fleetlayer-1password reveal --caller <tab>@<node>`: the MCP server the node runs for each connection.
pub async fn serve(caller: &str) {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"));
    let always_ask = std::env::var("FLEETLAYER_ALWAYS_ASK").ok();
    if let Some(r) = ungated(always_ask.as_deref()) {
        tracing::error!("{r}");
    }
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut out = tokio::io::stdout();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
        let refusal = (msg["method"] == "tools/call")
            .then(|| ungated_tool(always_ask.as_deref(), msg["params"]["name"].as_str().unwrap_or(TOOL)))
            .flatten();
        let answer = match &refusal {
            Some(r) => msg.get("id").map(|id| {
                json!({"jsonrpc": "2.0", "id": id, "result": {"isError": true, "content": [{"type": "text", "text": r}]}})
            }),
            None => handle(&home, caller, &msg).await,
        };
        if let Some(a) = answer
            && out.write_all(format!("{a}\n").as_bytes()).await.and(out.flush().await).is_err()
        {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(refs: &[&str]) -> Ask {
        let refs: Vec<String> = refs.iter().map(|s| s.to_string()).collect();
        Ask {
            set: reference_set(&refs),
            refs,
            why: "apply the infra playbook".into(),
            command: vec!["ansible-playbook".into(), "site.yml".into()],
            cwd: None,
        }
    }

    fn asks() -> BTreeMap<String, BTreeSet<String>> {
        [("mac".to_string(), ["op://infra/db/password".to_string(), "op://infra/k/v".to_string()].into())].into()
    }

    #[test]
    fn a_reveal_needs_a_grant_a_matching_set_and_a_reason() {
        let a = ask(&["op://infra/db/password", "op://infra/k/v"]);
        assert_eq!(check(&a, "infra@mac", &asks()).unwrap(), "mac");
        assert!(check(&a, "infra@agents", &asks()).unwrap_err().contains("isn't granted"));
        let mut b = a.clone();
        b.refs.push("op://infra/other/x".into());
        assert!(check(&b, "infra@mac", &asks()).unwrap_err().contains("SHA-256"), "the set names the refs");
        b.set = reference_set(&b.refs);
        assert!(check(&b, "infra@mac", &asks()).unwrap_err().contains("op://infra/other/x"));
        let mut c = a.clone();
        c.why = "  ".into();
        assert!(check(&c, "infra@mac", &asks()).is_err(), "a reason");
        c.why = "line\nbreak".into();
        assert!(check(&c, "infra@mac", &asks()).is_err());
        let mut d = a.clone();
        d.command = vec![];
        assert!(check(&d, "infra@mac", &asks()).is_err(), "a command");
        assert!(check(&a, "nobody", &asks()).is_err());
    }

    #[test]
    fn it_answers_only_behind_a_gate_that_always_asks() {
        assert!(ungated(None).is_some(), "no gate");
        assert!(ungated(Some("")).is_some(), "a gate that asks only by policy");
        assert!(ungated(Some("execute")).is_some());
        assert!(ungated(Some("execute, reveal")).is_none());
        assert!(ungated(Some("reveal")).is_none());
        assert!(ungated_tool(Some("reveal"), "fill").is_some(), "fill is asked for by its own name");
        assert!(ungated_tool(Some("reveal, fill"), "fill").is_none());
    }

    #[test]
    fn the_set_ignores_order_and_repeats() {
        let x = reference_set(&["op://b/i/f".into(), "op://a/i/f".into()]);
        assert_eq!(x, reference_set(&["op://a/i/f".into(), "op://b/i/f".into(), "op://b/i/f".into()]));
        // Fixed, as the CLI computes it (`fleetlayer secrets run`): SHA-256 of the sorted lines.
        assert_eq!(x, "29db5536cc690c13b8163205d00a3937932087afa5ae269ef60e3cdff1b1f7ff");
    }

    #[tokio::test]
    async fn the_mcp_server_lists_its_tool_and_says_when_the_source_is_down() {
        let home = tempfile::tempdir().unwrap();
        let init =
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}});
        let a = handle(home.path(), "x@mac", &init).await.unwrap();
        assert_eq!(a["result"]["serverInfo"]["name"], "fleetlayer-1password");
        assert!(
            handle(home.path(), "x@mac", &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
                .await
                .is_none()
        );
        let list =
            handle(home.path(), "x@mac", &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})).await.unwrap();
        assert_eq!(list["result"]["tools"][0]["name"], TOOL);
        assert_eq!(list["result"]["tools"][1]["name"], crate::fill::TOOL);
        let call =
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": TOOL, "arguments": {}}});
        let r = handle(home.path(), "x@mac", &call).await.unwrap();
        assert_eq!(r["result"]["isError"], true);
        assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("isn't running"));
    }
}
