//! `fleetlayer pages push` (`docs/plugins/pages.md`, "From another machine"). On the pushing machine, the CLI writes
//! one JSON line to `node.tools.sock` (`{"pages": <space>, "name", …}`); this node asks the control plane
//! (`link/pages_open`), which checks `write` on `page:<space>/<name>` and asks the node hosting the space to receive it
//! (`link/pages_serve`). That node runs its pages plugin's `receive` command with its stdio on the stream, so the page
//! format stays the plugin's business. A pages plugin says which spaces it hosts (`_fleetlayer.dev/pages/spaces`),
//! and the node passes the list on (`link/pages_spaces`) when it links and whenever it changes.

use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use fleetlayer_plugin::Peer;
use fleetlayer_protocol::ext;
use fleetlayer_protocol::link::{self as l, PagesChat, PagesChatServe, PagesOpen, PagesServe, ToolOpened};
use fleetlayer_protocol::rpc::RpcError;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::Node;

/// Every space this node's plugins host, sorted.
pub async fn spaces(node: &Node) -> Vec<String> {
    let mut all = vec![];
    for p in &node.plugins {
        all.extend(p.pages_spaces().await);
    }
    all.sort();
    all.dedup();
    all
}

/// Tells the control plane which spaces this node hosts, if it's linked (else it's sent when it links).
pub async fn announce(node: &Node) {
    if let Some(peer) = node.link.peer().await {
        announce_to(node, &peer).await;
    }
}

pub async fn announce_to(node: &Node, peer: &Peer) {
    peer.notify(l::method::PAGES_SPACES, &json!({ "spaces": spaces(node).await }));
}

// ---------------------------------------------------------------- receiving, on the node that hosts the space

pub async fn serve(node: Arc<Node>, req: PagesServe) -> Result<Value, RpcError> {
    let mut plugin = None;
    for p in &node.plugins {
        if p.pages_spaces().await.contains(&req.space) {
            plugin = Some(p.clone());
            break;
        }
    }
    let plugin =
        plugin.ok_or_else(|| RpcError::not_here(format!("{} hosts no pages space {}", node.name, req.space)))?;
    let mut args = vec!["receive".to_string(), "--space".into(), req.space.clone(), "--name".into(), req.name.clone()];
    args.extend(["--caller".into(), req.caller.clone()]);
    if req.untrusted {
        args.push("--untrusted".into());
    }
    if req.new {
        args.push("--new".into());
    }
    if let Some(d) = &req.date {
        args.extend(["--date".into(), d.clone()]);
    }
    let config = serde_json::to_string(&plugin.config.config).map_err(RpcError::internal)?;
    let mut child = tokio::process::Command::new(&plugin.config.command)
        .args(&args)
        .env("FLEETLAYER_PAGES_CONFIG", config)
        .current_dir(&node.home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| RpcError::refused(format!("starting {} receive: {e}", plugin.config.command)))?;
    let ws = crate::tools::connect_stream(&node, &req.stream_id, "serve")
        .await
        .map_err(|e| RpcError::refused(e.to_string()))?;
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return Err(RpcError::internal("the receiver's pipes didn't open"));
    };
    if let Some(stderr) = child.stderr.take() {
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::info!("{line}");
            }
        });
    }
    tracing::info!(space = %req.space, name = %req.name, caller = %req.caller, "receiving a page push");
    tokio::spawn(async move {
        crate::tools::pipe(stdout, stdin, ws).await;
        // A push the other side abandoned mustn't leave the receiver waiting for bytes.
        if tokio::time::timeout(Duration::from_secs(10), child.wait()).await.is_err() {
            let _ = child.kill().await;
        }
    });
    Ok(json!({}))
}

// ---------------------------------------------------------------- sharing

/// `node/share` from the CLI (`fleetlayer pages share|unshare|shares`, `fleetlayer session share|unshare|shares`):
/// `{page: "<space>/<folder>"}` or `{to: "<tab>[@<node>]" | "session:<id>@<node>"}`, with `action, with?, until?, why?,
/// chat?, edit?, agents?`, from the calling session, decided by the control plane as its `share` on the page or the
/// session. A session named without a node is one of this node's.
pub async fn share(node: &Node, p: Value, caller: String) -> Result<Value, RpcError> {
    let to = match (p["page"].as_str(), p["to"].as_str()) {
        (Some(page), _) => {
            let (space, folder) = page
                .trim_matches('/')
                .split_once('/')
                .ok_or_else(|| RpcError::invalid_params("say the page as <space>/<folder>"))?;
            format!("page:{space}/{folder}")
        }
        (None, Some(to)) => session_target(to, &node.name),
        (None, None) => String::new(),
    };
    let s = |k: &str| p[k].as_str().map(str::to_string);
    let req = l::ShareRequest {
        to,
        action: s("action").unwrap_or_else(|| "list".into()),
        with: s("with"),
        until: s("until"),
        caller,
        justification: s("why"),
        chat: p["chat"].as_bool().unwrap_or(false),
        edit: p["edit"].as_bool().unwrap_or(false),
        agents: p["agents"].as_bool().unwrap_or(false),
    };
    let peer = node
        .link
        .peer()
        .await
        .ok_or_else(|| RpcError::not_here(format!("{} isn't linked to a control plane now", node.name)))?;
    peer.request_within(l::method::SHARE, &req, Duration::from_secs(30)).await.map_err(|e| {
        if e.code == fleetlayer_protocol::rpc::code::METHOD_NOT_FOUND {
            RpcError::refused("the control plane is too old to share pages or sessions: update it")
        } else {
            e
        }
    })
}

/// A session as the control plane takes it: `session:<id>@<node>` and `<name>@<node>` as they are, a bare name (a tab
/// or a session ID) on this node.
fn session_target(to: &str, here: &str) -> String {
    let to = to.trim();
    if to.starts_with("session:") || to.contains('@') { to.to_string() } else { format!("{to}@{here}") }
}

// ---------------------------------------------------------------- chat

/// A chat reply or history read the control plane allowed: to the pages plugin hosting the space.
pub async fn chat_serve(node: &Node, req: PagesChatServe) -> Result<Value, RpcError> {
    for p in &node.plugins {
        if p.pages_spaces().await.contains(&req.space) {
            let peer = p.peer().await.ok_or_else(|| RpcError::not_here("the pages plugin isn't running"))?;
            return peer.request_within(ext::method::PAGES_CHAT, &req, Duration::from_secs(15)).await;
        }
    }
    Err(RpcError::not_here(format!("{} hosts no pages space {}", node.name, req.space)))
}

/// `node/pages_chat` from the CLI (`fleetlayer pages reply|chat`): `{page: "<space>/<folder>", text?, why?}` from the
/// calling session, through the control plane.
pub async fn chat(
    node: &Node,
    page: &str,
    text: Option<String>,
    why: Option<String>,
    caller: String,
) -> Result<Value, RpcError> {
    let (space, folder) = page
        .trim_matches('/')
        .split_once('/')
        .ok_or_else(|| RpcError::invalid_params("say the page as <space>/<folder>"))?;
    let peer = node
        .link
        .peer()
        .await
        .ok_or_else(|| RpcError::not_here(format!("{} isn't linked to a control plane now", node.name)))?;
    let req = PagesChat { space: space.into(), folder: folder.into(), caller, text, justification: why };
    peer.request_within(l::method::PAGES_CHAT, &req, Duration::from_secs(30)).await.map_err(|e| {
        if e.code == fleetlayer_protocol::rpc::code::METHOD_NOT_FOUND {
            RpcError::refused("the control plane is too old for page chat: update it")
        } else {
            e
        }
    })
}

// ---------------------------------------------------------------- pushing, on the CLI's node

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenRequest {
    /// The space.
    pub pages: String,
    pub name: String,
    #[serde(default)]
    pub new: bool,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub why: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub address: Option<String>,
}

/// One push from the CLI: `{"ok":true}` and then the stream's bytes, or `{"error"}`.
pub async fn handle<R, W>(node: Arc<Node>, req: OpenRequest, r: R, mut w: W)
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    match open(&node, req).await {
        Ok(ws) => {
            if w.write_all(b"{\"ok\":true}\n").await.is_ok() {
                crate::tools::pipe(r, w, ws).await;
            }
        }
        Err(e) => {
            let _ = w.write_all(format!("{}\n", json!({ "error": e })).as_bytes()).await;
        }
    }
}

async fn open(
    node: &Node,
    req: OpenRequest,
) -> Result<tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>, String> {
    let caller = match &req.session_id {
        Some(id) => node.registry.get(id).await,
        None => None,
    };
    let caller = match (caller, &req.address) {
        (Some(c), _) => Some(c),
        (None, Some(a)) => node.registry.by_address(a).await,
        (None, None) => None,
    };
    let caller = caller.as_ref().and_then(|c| c.tab().map(str::to_string)).unwrap_or_else(|| "-".into());
    let peer = node.link.peer().await.ok_or_else(|| format!("{} isn't linked to a control plane now", node.name))?;
    let open =
        PagesOpen { space: req.pages, name: req.name, caller, new: req.new, date: req.date, justification: req.why };
    let opened: ToolOpened =
        peer.request_within(l::method::PAGES_OPEN, &open, Duration::from_secs(30)).await.map_err(|e| {
            if e.code == fleetlayer_protocol::rpc::code::METHOD_NOT_FOUND {
                "the control plane is too old for pages push: update it".to_string()
            } else {
                e.message
            }
        })?;
    crate::tools::connect_stream(node, &opened.stream_id, "use").await.map_err(|e| e.to_string())
}
