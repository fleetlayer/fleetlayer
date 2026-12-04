//! The node's link to the control plane: one outbound WebSocket (so it works behind NAT, with no port open on the
//! machine), JSON-RPC both ways, reconnecting with backoff. The node pushes its sessions and their changes; the
//! control plane asks it to deliver messages and events to its sessions.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use fleetlayer_plugin::{Handler, Peer, answer, params};
use fleetlayer_protocol::ext;
use fleetlayer_protocol::link::{self as l, DeliverRequest, Hello, SessionGone, SessionPush, SessionsPush, Welcome};
use fleetlayer_protocol::rpc::RpcError;
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::{Mutex, mpsc};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use crate::Node;
use crate::config::ControlConfig;
use crate::sessions::Change;

const MAX_BACKOFF: Duration = Duration::from_secs(60);
/// The control plane pings every linked node every 30 seconds. A link that hears nothing at all for this long (no
/// ping, no other frame) died without saying so: a laptop that slept, a NAT that forgot the connection. The node then
/// drops it and links again, with the usual backoff, instead of waiting for a close that never comes.
pub const READ_DEADLINE: Duration = Duration::from_secs(100);

/// Notifications held while the link is down (summaries), sent in order when it's back. The oldest go first when
/// it's full: the plugin's files keep everything anyway.
const HOLD_LIMIT: usize = 5000;

#[derive(Default)]
pub struct Link {
    peer: Mutex<Option<Peer>>,
    /// The name the control plane knows this node by (its welcome), which can differ from node.yaml's.
    welcomed: Mutex<Option<String>>,
    last_error: Mutex<Option<String>>,
    held: Mutex<std::collections::VecDeque<(String, Value)>>,
    /// The local address the link goes out from, while linked: which network this machine is on now.
    local_ip: Mutex<Option<std::net::IpAddr>>,
    /// The control plane's link URL in use now, when it differs from node.yaml's (it moved, and saving failed).
    url: Mutex<Option<String>>,
    /// Where the control plane said it moved to (`link/moved`): tried first, with the old address as the fallback,
    /// until the move is confirmed (then saved) or an hour passes (then dropped).
    moved_to: Mutex<Option<Moving>>,
    /// Asked to link again now (`node/relink`, after a control-plane move or its rollback) instead of waiting out the
    /// backoff.
    relink: tokio::sync::Notify,
}

#[derive(Debug, Clone)]
struct Moving {
    url: String,
    proof: String,
    since: std::time::Instant,
}

/// How long a `link/moved` address is tried before the node gives up on it and stays with the one it has.
const MOVED_TRY_FOR: Duration = Duration::from_secs(3600);

/// Whether the node follows a `link/moved` from `current` to `new`: a `ws://` or `wss://` link URL, never from
/// `wss://` down to plain `ws://`, and with a proof to check.
pub fn follows_move(current: &str, new: &str, proof: Option<&str>) -> Result<(), &'static str> {
    if !(new.starts_with("ws://") || new.starts_with("wss://")) {
        return Err("not a ws:// or wss:// address");
    }
    if current.starts_with("wss://") && new.starts_with("ws://") {
        return Err("it would drop TLS (wss:// to ws://)");
    }
    if proof.is_none_or(|p| p.len() < 32 || !p.bytes().all(|b| b.is_ascii_hexdigit())) {
        return Err("it carries no proof to check the new address against");
    }
    Ok(())
}

/// The control plane's web address for a link URL: `wss://c.example/v1/link` → `https://c.example`.
fn web_base(link: &str) -> String {
    let u = link.replacen("wss://", "https://", 1).replacen("ws://", "http://", 1);
    u.strip_suffix("/v1/link").unwrap_or(&u).trim_end_matches('/').to_string()
}

/// Whether the address holds the moved control plane's state: `Some(confirmed)`, or None (wrong place, or not up).
async fn check_proof(m: &Moving) -> Option<bool> {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(5)).build().ok()?;
    // The proof is hex (`follows_move` checks), so it goes in the URL as it is.
    let r = client.get(format!("{}/v1/move-proof?nonce={}", web_base(&m.url), m.proof)).send().await.ok()?;
    if !r.status().is_success() {
        return None;
    }
    r.json::<Value>().await.ok()?["confirmed"].as_bool()
}

impl Link {
    /// The name the control plane last welcomed this node by.
    pub async fn welcomed(&self) -> Option<String> {
        self.welcomed.lock().await.clone()
    }

    #[cfg(test)]
    pub async fn set_welcomed(&self, name: &str) {
        *self.welcomed.lock().await = Some(name.to_string());
    }

    pub async fn peer(&self) -> Option<Peer> {
        self.peer.lock().await.clone().filter(|p| !p.is_closed())
    }

    /// Send a notification to the control plane now, or hold it until the link is back.
    pub async fn send_or_hold(&self, method: &str, params: Value) {
        if let Some(peer) = self.peer().await
            && peer.notify(method, &params)
        {
            return;
        }
        let mut held = self.held.lock().await;
        if held.len() == HOLD_LIMIT {
            held.pop_front();
        }
        held.push_back((method.to_string(), params));
    }

    async fn flush(&self, peer: &Peer) {
        let mut held = self.held.lock().await;
        while let Some((m, p)) = held.pop_front() {
            if !peer.notify(&m, &p) {
                held.push_front((m, p));
                return;
            }
        }
    }

    /// The local address the link goes out from, while linked.
    pub async fn local_ip(&self) -> Option<std::net::IpAddr> {
        self.peer().await?;
        *self.local_ip.lock().await
    }

    /// The control plane's link URL now: a moved one once linked there, else None (node.yaml's).
    pub async fn url(&self) -> Option<String> {
        self.url.lock().await.clone()
    }

    async fn moved_to(&self) -> Option<Moving> {
        let mut m = self.moved_to.lock().await;
        if m.as_ref().is_some_and(|x| x.since.elapsed() > MOVED_TRY_FOR) {
            tracing::warn!("the control plane's move was never confirmed; staying with the address in node.yaml");
            *m = None;
        }
        m.clone()
    }

    /// Link again at once if not linked now, skipping what's left of the backoff (a control plane that just came
    /// back after a move or its rollback). Answers whether it was linked already (then nothing changes).
    pub async fn relink_now(&self) -> bool {
        if self.peer().await.is_some() {
            return true;
        }
        self.relink.notify_one();
        false
    }

    pub async fn state(&self) -> Value {
        json!({"connected": self.peer().await.is_some(), "lastError": *self.last_error.lock().await})
    }
}

/// Stay linked for as long as the node runs. After `link/moved`, the new address is tried first, but only once it
/// shows the move's proof (so the token never goes anywhere else), and the address in node.yaml stays the fallback
/// until the move is confirmed: a move that's undone costs nothing.
pub async fn run(node: Arc<Node>, mut cfg: ControlConfig) {
    let mut backoff = Duration::from_secs(1);
    loop {
        if let Some(u) = node.link.url().await {
            cfg.url = u;
        }
        let moving = node.link.moved_to().await.filter(|m| m.url != cfg.url);
        let mut urls = vec![];
        if let Some(m) = &moving {
            match check_proof(m).await {
                Some(_) => urls.push(m.url.clone()),
                None => {
                    tracing::info!(url = %m.url, "the control plane's new address doesn't show the move's proof yet")
                }
            }
        }
        urls.push(cfg.url.clone());
        for url in urls {
            let attempt = ControlConfig { url: url.clone(), ..cfg.clone() };
            match connect_once(&node, &attempt).await {
                Ok(()) => {
                    backoff = Duration::from_secs(1);
                    tracing::warn!("the control plane link closed; reconnecting");
                    break;
                }
                Err(e) => {
                    tracing::warn!(%url, "linking to the control plane: {e}");
                    *node.link.last_error.lock().await = Some(e.to_string());
                }
            }
        }
        *node.link.peer.lock().await = None;
        backoff = wait_to_relink(&node.link, backoff).await;
    }
}

/// Wait out `backoff` before linking again, unless asked to link now ([`Link::relink_now`]): the next backoff.
async fn wait_to_relink(link: &Link, backoff: Duration) -> Duration {
    tokio::select! {
        _ = tokio::time::sleep(backoff) => (backoff * 2).min(MAX_BACKOFF),
        _ = link.relink.notified() => {
            tracing::info!("linking again now, as asked");
            Duration::from_secs(1)
        }
    }
}

/// Linked at a moved control plane's address: wait for the move to be confirmed there (it passed its health check),
/// then keep the address, in node.yaml when it can be written. Until then node.yaml keeps the old one.
fn watch_confirmation(node: Arc<Node>, m: Moving) {
    tokio::spawn(async move {
        while m.since.elapsed() < MOVED_TRY_FOR {
            if node.link.moved_to.lock().await.as_ref().is_none_or(|x| x.url != m.url) {
                return;
            }
            if check_proof(&m).await == Some(true) {
                confirmed(&node, &m.url).await;
                return;
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    });
}

async fn confirmed(node: &Node, url: &str) {
    *node.link.moved_to.lock().await = None;
    *node.link.url.lock().await = Some(url.to_string());
    match crate::config::set_control_url(&node.config_path, url) {
        Ok(()) => {
            tracing::info!(%url, path = %node.config_path.display(), "the control plane moved: saved its new address")
        }
        Err(e) => tracing::warn!(
            %url,
            "the control plane moved, but its new address couldn't be saved to {} ({e}): set control.url there by hand",
            node.config_path.display()
        ),
    }
}

async fn connect_once(node: &Arc<Node>, cfg: &ControlConfig) -> anyhow::Result<()> {
    // A join token in the token file: traded for the node's own token first (a fresh or recreated machine).
    crate::join::exchange_if_joining(&cfg.token_file, &cfg.url, &node.public_key, &node.identity).await?;
    let token = std::fs::read_to_string(&cfg.token_file)
        .map_err(|e| anyhow::anyhow!("reading the node token {}: {e}", cfg.token_file.display()))?;
    let mut req = cfg.url.as_str().into_client_request()?;
    req.headers_mut().insert("authorization", format!("Bearer {}", token.trim()).parse()?);
    // The node's token goes in the clear over ws://: only to a private address, and to the one that was checked.
    let pinned = crate::join::clear_target(&cfg.url).await?;
    let connect = async {
        match pinned {
            Some((_, addr)) => {
                let tcp = tokio::net::TcpStream::connect(addr).await?;
                tokio_tungstenite::client_async(req, tokio_tungstenite::MaybeTlsStream::Plain(tcp))
                    .await
                    .map_err(anyhow::Error::from)
            }
            None => tokio_tungstenite::connect_async(req).await.map_err(anyhow::Error::from),
        }
    };
    let (ws, _) = tokio::time::timeout(Duration::from_secs(15), connect)
        .await
        .map_err(|_| anyhow::anyhow!("no answer from {} within 15s", cfg.url))??;
    let local = match ws.get_ref() {
        tokio_tungstenite::MaybeTlsStream::Plain(s) => s.local_addr().ok(),
        tokio_tungstenite::MaybeTlsStream::Rustls(s) => s.get_ref().0.local_addr().ok(),
        _ => None,
    };
    *node.link.local_ip.lock().await = local.map(|a| a.ip());
    let (mut sink, mut stream) = ws.split();
    let (in_tx, in_rx) = mpsc::channel::<String>(256);
    let (out_tx, mut out_rx) = mpsc::channel::<String>(256);
    let scrub_node = node.clone();
    let writer = tokio::spawn(async move {
        while let Some(frame) = out_rx.recv().await {
            // Everything this node sends the control plane passes here: no delivered secret leaves in it.
            let frame = if scrub_node.secrets.scrubber().finds(&frame) {
                let context = crate::secrets::frame_context(&frame);
                crate::secrets::scrub(&scrub_node, &frame, &context).into_owned()
            } else {
                frame
            };
            if sink.send(Message::Text(frame.into())).await.is_err() {
                break;
            }
        }
    });
    let url = cfg.url.clone();
    let reader = tokio::spawn(async move {
        if read_frames(&mut stream, &in_tx, READ_DEADLINE).await == ReadEnd::Silent {
            tracing::warn!(%url, "nothing from the control plane for {}s; linking again", READ_DEADLINE.as_secs());
        }
    });
    let (peer, task) = fleetlayer_plugin::connect_frames(in_rx, out_tx, Arc::new(FromControl { node: node.clone() }));

    let hello = Hello {
        protocol: fleetlayer_protocol::PROTOCOL,
        version: env!("CARGO_PKG_VERSION").into(),
        commit: fleetlayer_protocol::build::commit().map(String::from),
        machine: node.machine.clone(),
        user: node.user.clone(),
        public_key: Some(node.public_key.clone()),
        pq_public_key: Some(node.pq_public_key.clone()),
        windows: node.windows.watched(),
        capacity: Some(node.capacity.clone()).filter(|c| !c.is_empty()),
    };
    let welcome: Welcome = peer.request(l::method::HELLO, &hello).await.map_err(|e| anyhow::anyhow!("{e}"))?;
    if welcome.node != node.name {
        tracing::warn!(
            "the control plane knows this node as {}, and node.yaml calls it {}; set name: {} in node.yaml",
            welcome.node,
            node.name,
            welcome.node
        );
    }
    tracing::info!(url = %cfg.url, node = %welcome.node, "linked to the control plane");
    *node.link.welcomed.lock().await = Some(welcome.node.clone());
    let moving = node.link.moved_to.lock().await.clone();
    if let Some(m) = moving.filter(|m| m.url == cfg.url) {
        watch_confirmation(node.clone(), m);
    }
    *node.link.peer.lock().await = Some(peer.clone());
    *node.link.last_error.lock().await = None;

    // The whole list first, then every change. A watcher that falls behind sends the whole list again.
    let mut changes = node.registry.subscribe();
    push_all(node, &peer).await;
    node.link.flush(&peer).await;
    crate::readings::resubscribe(node, &peer).await;
    crate::sync::relinked(node).await;
    crate::pages::announce_to(node, &peer).await;
    crate::me::announce_to(node, &peer).await;
    let pusher = {
        let (node, peer) = (node.clone(), peer.clone());
        tokio::spawn(async move {
            loop {
                match changes.recv().await {
                    Ok(Change::Reset) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        push_all(&node, &peer).await
                    }
                    Ok(Change::Updated { session }) => {
                        peer.notify(
                            l::method::SESSION,
                            &SessionPush { session: serde_json::to_value(&session).unwrap_or_default() },
                        );
                    }
                    Ok(Change::Removed { session_id, renamed_to }) => {
                        peer.notify(l::method::SESSION_GONE, &SessionGone { session_id, renamed_to });
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                }
            }
        })
    };
    let _ = task.await;
    pusher.abort();
    reader.abort();
    writer.abort();
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum ReadEnd {
    /// The control plane closed the link, or it failed.
    Closed,
    /// Nothing arrived within the deadline.
    Silent,
}

/// Pass the link's text frames on until it closes or stays silent for `deadline`. Any frame counts as a sign of life
/// (a WebSocket ping too); only text frames carry JSON-RPC.
async fn read_frames<S, E>(stream: &mut S, to: &mpsc::Sender<String>, deadline: Duration) -> ReadEnd
where
    S: futures::Stream<Item = Result<Message, E>> + Unpin,
{
    loop {
        let msg = match tokio::time::timeout(deadline, stream.next()).await {
            Err(_) => return ReadEnd::Silent,
            Ok(Some(Ok(m))) => m,
            Ok(_) => return ReadEnd::Closed,
        };
        match msg {
            Message::Text(t) => {
                if to.send(t.to_string()).await.is_err() {
                    return ReadEnd::Closed;
                }
            }
            Message::Close(_) => return ReadEnd::Closed,
            _ => {}
        }
    }
}

async fn push_all(node: &Node, peer: &Peer) {
    let sessions = node.registry.all().await.iter().filter_map(|s| serde_json::to_value(s).ok()).collect();
    peer.notify(l::method::SESSIONS, &SessionsPush { sessions });
}

struct FromControl {
    node: Arc<Node>,
}

/// What the control plane may ask a node that holds a plane signer (a plugin granted `plane.sign`): only the signer's
/// own requests, a ping and its token's rotation. Anything else that node could do for the control plane (a session,
/// a terminal, a shared command or tool, a file) would run as the signer's Unix user, where a control plane taken
/// over could confirm a join or read the plane's key.
fn signer_node_allows(method: &str) -> bool {
    matches!(
        method,
        ext::method::PING
            | l::method::PLANE_CARD
            | l::method::PLANE_JOIN
            | l::method::PLANE_LINK_PROOF
            | l::method::PLANE_PEERS
            | l::method::TOKEN_ROTATE
    )
}

#[async_trait]
impl Handler for FromControl {
    async fn request(&self, _peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
        if self.node.signs_for_plane() && !signer_node_allows(method) {
            tracing::warn!(method, "refused a control plane request: this node holds the plane signer");
            return Err(RpcError::refused(
                "this node holds the plane signer: it serves only the signer's requests (docs/plane-identity.md)",
            ));
        }
        match method {
            ext::method::PING => Ok(json!({})),
            l::method::SYNC_DELIVER => crate::sync::deliver(&self.node, params(p)?).await,
            l::method::TOKEN_ROTATE => {
                let file = self.node.control.as_ref().map(|c| c.token_file.as_path());
                crate::join::rotate(file, &params(p)?).map_err(RpcError::refused)?;
                Ok(json!({}))
            }
            l::method::PARSE => crate::parsers::serve(&self.node, params(p)?).await,
            l::method::TOOL_SERVE => crate::tools::serve(self.node.clone(), params(p)?).await,
            l::method::TERMINAL_SERVE => crate::terminals::serve(self.node.clone(), params(p)?).await,
            l::method::COMMAND_SERVE => crate::commands::serve(self.node.clone(), params(p)?).await,
            l::method::PAGES_SERVE => crate::pages::serve(self.node.clone(), params(p)?).await,
            l::method::PLANE_CARD => crate::plane::card(&self.node, params(p)?).await,
            l::method::PLANE_JOIN => crate::plane::join(&self.node, params(p)?).await,
            l::method::PLANE_LINK_PROOF => crate::plane::link_proof(&self.node, params(p)?).await,
            l::method::PLANE_PEERS => crate::plane::peers(&self.node, params(p)?).await,
            l::method::PAGES_CHAT_SERVE => crate::pages::chat_serve(&self.node, params(p)?).await,
            l::method::SESSION_SERVE => crate::start::serve(&self.node, params(p)?).await,
            l::method::SESSION_ACT_SERVE => crate::act::serve(&self.node, params(p)?).await,
            l::method::TRANSCRIPT_SERVE => {
                let r: l::TranscriptServe = params(p)?;
                tracing::info!(session = %r.session, caller = %r.caller, "transcript read");
                answer(&crate::transcripts::read_here(&self.node, &r.session, &r.range).await?)
            }
            l::method::TRANSCRIPT_SEARCH_SERVE => {
                let r: l::TranscriptSearchServe = params(p)?;
                tracing::info!(caller = %r.caller, "transcript search");
                answer(&crate::transcripts::search_here(&self.node, &r.query).await?)
            }
            l::method::INSTRUCTIONS => crate::instructions::serve(&self.node, params(p)?).await,
            l::method::OWN_FILE_READ => crate::own_files::serve_read(&self.node, params(p)?),
            l::method::OWN_FILE_APPLY => crate::own_files::serve_apply(&self.node, params(p)?).await,
            l::method::CATCHUP => {
                self.node.ask_observer(ext::method::SUMMARY_CATCHUP, &p, Duration::from_secs(480)).await
            }
            l::method::DELIVER => {
                let r: DeliverRequest = params(p)?;
                let session = crate::deliver::resolve(&self.node, &r.name).await?;
                // This node builds the texts for its routes: the line naming a message's sender is added here.
                let w = ext::Warnings { outside_data: r.outside_data, untrusted_sender: r.untrusted_sender };
                let mut text = r.text.clone();
                // A CI subscription that heard nothing by its deadline: what GitHub itself says of the commit's runs,
                // asked once from here (the control plane holds no credentials).
                if r.subkind.as_deref() == Some("subscription.expired")
                    && let Some((repo, sha)) = r.repeat_key.as_deref().and_then(crate::ci_check::commit_of)
                {
                    text.push_str("\n\n");
                    text.push_str(&crate::ci_check::summary(&repo, &sha).await);
                }
                // Outside data framed here with a fresh token, or an event framed by the control plane with its own.
                let token = r.outside_token.clone().unwrap_or_else(crate::deliver::outside_token);
                let body = ext::message_body(&text, w, &token);
                let meta = (r.outside_token.is_some() || r.outside_data || r.untrusted_sender)
                    .then(|| ext::outside_meta(&token));
                // Only the control plane's own usage notices pass a usage hold: they come over this link, never from
                // anything on this node.
                let hold = crate::deliver::Hold {
                    pass: r.subkind.as_deref().is_some_and(|k| k.starts_with("usage.")),
                    repeat_key: r.repeat_key.clone(),
                };
                let marks = crate::deliver::Marks {
                    untrusted: r.untrusted,
                    subkind: r.subkind,
                    queue: r.queue,
                    repeat_key: r.repeat_key,
                };
                let d = crate::deliver::build(&session, r.delivery_id, r.kind, marks, r.from, body, meta);
                answer(&crate::deliver::deliver(&self.node, &session, &d, r.queue, hold).await?)
            }
            l::method::EVENT_DELIVER => {
                let r: l::EventDeliverRequest = params(p)?;
                crate::plugins::deliver_event(&self.node, &r.plugin, &r.delivery).await?;
                Ok(serde_json::json!({}))
            }
            _ => Err(RpcError::method_not_found(method)),
        }
    }

    async fn notification(&self, _peer: &Peer, method: &str, p: Value) {
        // A node holding the plane signer takes no notification from the control plane, not even a move: a control
        // plane someone has taken over could "prove" a move to an address of theirs. Its admin changes control.url by
        // hand (docs/plane-identity.md).
        if self.node.signs_for_plane() {
            if method == l::method::MOVED {
                tracing::warn!("ignored link/moved: this node holds the plane signer, so its admin moves it by hand");
            }
            return;
        }
        if method == l::method::MOVED {
            let Ok(m) = serde_json::from_value::<l::Moved>(p) else {
                tracing::warn!("ignored a link/moved it couldn't read");
                return;
            };
            let current = self.node.link.url().await.or_else(|| self.node.control.as_ref().map(|c| c.url.clone()));
            match follows_move(current.as_deref().unwrap_or(""), &m.url, m.proof.as_deref()) {
                Ok(()) => {
                    tracing::info!(url = %m.url, "the control plane is moving; trying its new address once it shows the move's proof");
                    let proof = m.proof.unwrap_or_default();
                    *self.node.link.moved_to.lock().await =
                        Some(Moving { url: m.url, proof, since: std::time::Instant::now() });
                }
                Err(why) => tracing::warn!(url = %m.url, "ignored link/moved: {why}"),
            }
            return;
        }
        if method == l::method::USAGE_PAUSED {
            match serde_json::from_value::<l::UsagePaused>(p) {
                Ok(u) => {
                    let released = self.node.holds.set(u.sessions).await;
                    let node = self.node.clone();
                    // Delivering takes a while: not on the link's reader.
                    tokio::spawn(async move {
                        for r in released {
                            crate::deliver::release(&node, r).await;
                        }
                    });
                }
                Err(e) => tracing::warn!("a usage pause list the node can't read: {e}"),
            }
            return;
        }
        if method == l::method::READING_UPDATE {
            crate::readings::update(&self.node, &p).await;
            return;
        }
        if method == l::method::WINDOW {
            match serde_json::from_value::<l::WindowNotice>(p) {
                // Closing sessions and running hooks takes a while: not on the link's reader.
                Ok(n) => drop(tokio::spawn(crate::window::notice(self.node.clone(), n))),
                Err(e) => tracing::warn!("a window notice the node can't read: {e}"),
            }
            return;
        }
        if method == l::method::SYNC_WANTED
            && let (Some(bundle), Some(node)) = (p["bundle"].as_str(), p["node"].as_str())
        {
            crate::sync::wanted(&self.node, bundle, node).await;
        }
    }
}

#[cfg(test)]
mod tests {
    /// A node holding the plane signer serves the control plane only the signer's requests (and a ping and its token's
    /// rotation): no session, terminal, command, tool, page, transcript, file or message.
    #[test]
    fn a_signer_node_serves_only_the_signers_requests() {
        use super::*;
        for m in [
            l::method::PLANE_CARD,
            l::method::PLANE_JOIN,
            l::method::PLANE_LINK_PROOF,
            l::method::PLANE_PEERS,
            ext::method::PING,
            l::method::TOKEN_ROTATE,
        ] {
            assert!(signer_node_allows(m), "{m}");
        }
        for m in [
            l::method::SESSION_SERVE,
            l::method::SESSION_ACT_SERVE,
            l::method::TERMINAL_SERVE,
            l::method::COMMAND_SERVE,
            l::method::TOOL_SERVE,
            l::method::PAGES_SERVE,
            l::method::PAGES_CHAT_SERVE,
            l::method::TRANSCRIPT_SERVE,
            l::method::TRANSCRIPT_SEARCH_SERVE,
            l::method::OWN_FILE_READ,
            l::method::OWN_FILE_APPLY,
            l::method::SYNC_DELIVER,
            l::method::DELIVER,
            l::method::PARSE,
            l::method::INSTRUCTIONS,
            l::method::CATCHUP,
        ] {
            assert!(!signer_node_allows(m), "{m}");
        }
    }

    /// After a control plane came back (a move rolled back), the node links at once when asked, not after the rest
    /// of a backoff that can reach a minute (sc-8440).
    #[tokio::test]
    async fn asked_to_relink_it_skips_the_rest_of_its_backoff() {
        crate::test_watchdog::watch();
        let link = Link::default();
        let started = std::time::Instant::now();
        let waiting = super::wait_to_relink(&link, MAX_BACKOFF);
        tokio::pin!(waiting);
        tokio::select! {
            _ = &mut waiting => panic!("it didn't wait"),
            _ = tokio::time::sleep(Duration::from_millis(100)) => {}
        }
        assert!(!link.relink_now().await, "not linked");
        assert_eq!(waiting.await, Duration::from_secs(1), "the backoff starts again");
        assert!(started.elapsed() < Duration::from_secs(5));
        // Not asked: the backoff doubles, up to its cap.
        assert_eq!(super::wait_to_relink(&link, Duration::from_millis(10)).await, Duration::from_millis(20));
    }

    use super::*;

    #[test]
    fn a_move_is_followed_only_with_a_proof_and_never_down_to_plain_ws() {
        let proof = "ab".repeat(24);
        assert!(follows_move("ws://127.0.0.1:7600/v1/link", "ws://10.0.0.5:7600/v1/link", Some(&proof)).is_ok());
        assert!(follows_move("ws://127.0.0.1:7600/v1/link", "wss://c.example/v1/link", Some(&proof)).is_ok());
        assert!(follows_move("wss://c.example/v1/link", "ws://10.0.0.5:7600/v1/link", Some(&proof)).is_err());
        assert!(follows_move("ws://a/v1/link", "http://b/v1/link", Some(&proof)).is_err());
        assert!(follows_move("ws://a/v1/link", "ws://b/v1/link", None).is_err());
        assert!(follows_move("ws://a/v1/link", "ws://b/v1/link", Some("short")).is_err());
        assert!(follows_move("ws://a/v1/link", "ws://b/v1/link", Some(&"z&x=".repeat(12))).is_err(), "hex only");
        assert_eq!(web_base("wss://c.example/v1/link"), "https://c.example");
        assert_eq!(web_base("ws://10.0.0.5:7600/v1/link"), "http://10.0.0.5:7600");
    }

    /// A stub control plane that sends a frame and a ping, then goes quiet without closing: the node notices the
    /// silence within its deadline, while a link that's only quiet for less than that stays up.
    #[tokio::test]
    async fn a_link_that_goes_silent_is_dropped() {
        crate::test_watchdog::watch();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            ws.send(Message::Text("{\"jsonrpc\":\"2.0\",\"method\":\"x\"}".into())).await.unwrap();
            tokio::time::sleep(Duration::from_millis(150)).await;
            ws.send(Message::Ping(vec![1].into())).await.unwrap();
            // Then nothing, and no close: the connection stays open, as a dead NAT path would look.
            tokio::time::sleep(Duration::from_secs(30)).await;
            drop(ws);
        });
        let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/v1/link")).await.unwrap();
        let (_sink, mut stream) = ws.split();
        let (tx, mut rx) = mpsc::channel(8);
        let started = std::time::Instant::now();
        let end = read_frames(&mut stream, &tx, Duration::from_millis(400)).await;
        assert_eq!(end, ReadEnd::Silent);
        let took = started.elapsed();
        assert!(took >= Duration::from_millis(500), "the ping kept it alive past the first deadline: {took:?}");
        assert!(took < Duration::from_secs(5), "{took:?}");
        assert_eq!(rx.recv().await.as_deref(), Some("{\"jsonrpc\":\"2.0\",\"method\":\"x\"}"));
        server.abort();
    }

    #[tokio::test]
    async fn a_link_the_control_plane_closes_ends_as_closed() {
        crate::test_watchdog::watch();
        let (tx, _rx) = mpsc::channel(8);
        let mut stream = futures::stream::iter(vec![Ok::<_, std::io::Error>(Message::Close(None))]);
        assert_eq!(read_frames(&mut stream, &tx, Duration::from_secs(5)).await, ReadEnd::Closed);
        let mut ended = futures::stream::iter(Vec::<Result<Message, std::io::Error>>::new());
        assert_eq!(read_frames(&mut ended, &tx, Duration::from_secs(5)).await, ReadEnd::Closed);
    }

    #[test]
    fn the_deadline_outlasts_three_missed_pings() {
        // The control plane pings every 30 s: three gone by means the link is dead, not slow.
        assert!(READ_DEADLINE > Duration::from_secs(90));
    }
}
