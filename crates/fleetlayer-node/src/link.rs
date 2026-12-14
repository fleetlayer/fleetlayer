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
/// The longest wait between tries for [`RELINK_WAIT`] after a link that worked closed, and after the node starts: the
/// control plane is most likely restarting for a deploy, or starting beside the node (a boot, a test's fleet), and
/// callers are waiting on it ([`Link::ask_through_restart`]), so the node finds it within seconds of its return
/// instead of after a backoff grown to half a minute (sc-9551: a node started with a control plane that took 16 s to
/// listen linked only at its sixth try, 31 s in).
const RESTART_BACKOFF: Duration = Duration::from_secs(3);

/// How long a caller waits for the control plane through a restart (the link down, or the control plane not answering)
/// before it fails closed: long enough for a deploy's restart, short enough that one that's really gone fails the call.
pub const RELINK_WAIT: Duration = Duration::from_secs(120);

/// How long a command or MCP tool call that needs the control plane waits for the link through a restart (sc-9875):
/// a deploy's restart is about 12 seconds, and the node links again within seconds of it. Shorter than the CLI's
/// wait for the node's answer (90 s, `NODE_WAIT` in fleetlayer-cli), so the caller hears why rather than a timeout.
pub const CALL_WAIT: Duration = Duration::from_secs(45);
/// How often the node pings its link (a WebSocket ping, which the control plane's WebSocket answers with a pong, any
/// version of it), so it hears something at least this often from a control plane that's there.
pub const PING_EVERY: Duration = Duration::from_secs(15);
/// A link that hears nothing at all for this long (no pong, no ping, no other frame) died without saying so: a NAT or
/// proxy that forgot the connection, a laptop that slept. The node then drops it and links again, with the usual
/// backoff, instead of waiting for a close that never comes.
pub const READ_DEADLINE: Duration = Duration::from_secs(45);

/// Notifications held while the link is down (summaries), sent in order when it's back. The oldest go first when
/// it's full: the plugin's files keep everything anyway.
const HOLD_LIMIT: usize = 5000;

#[derive(Default)]
pub struct Link {
    peer: Mutex<Option<Peer>>,
    /// The name the control plane knows this node by (its welcome), which can differ from node.yaml's.
    welcomed: Mutex<Option<String>>,
    /// The control plane's commit, as its last welcome named it (an older plane doesn't).
    plane_commit: Mutex<Option<String>>,
    last_error: Mutex<Option<String>>,
    /// The latest try to link was refused because a key this node presented doesn't match its pin (sc-10329): no build
    /// links until it joins again, so an update's trial can't judge the build meanwhile. Cleared when one is welcomed.
    key_refused: std::sync::atomic::AtomicBool,
    /// Each with the sealing generation it was made under: one made before the node began sealing isn't sent
    /// (sc-10145).
    held: Mutex<std::collections::VecDeque<(String, Value, u64)>>,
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
    /// Told each time the node links, for callers waiting out a restart ([`Link::peer_within`]).
    linked: tokio::sync::Notify,
    /// Goes up each time the node begins sealing session names ([`Link::began_sealing`]).
    sealed_generation: std::sync::atomic::AtomicU64,
    /// Set with the first bump of `sealed_generation`: names are sealed from then on, in memory, even before (or
    /// without) the flag file.
    sealing: std::sync::atomic::AtomicBool,
    /// The control plane's last welcome said it doesn't seal names. It decides that once, when it starts, so the answer
    /// holds for that link and until the next welcome, while the plane restarts: a send needn't ask it again (sc-11763).
    /// A plane that comes back sealing says so in its welcome, and [`Link::began_sealing`] then stops what was worked
    /// out in the clear (sc-10145).
    welcomed_unsealed: std::sync::atomic::AtomicBool,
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
pub fn follows_move(current: &str, new: &str, proof: &str) -> Result<(), &'static str> {
    if !(new.starts_with("ws://") || new.starts_with("wss://")) {
        return Err("not a ws:// or wss:// address");
    }
    if current.starts_with("wss://") && new.starts_with("ws://") {
        return Err("it would drop TLS (wss:// to ws://)");
    }
    if proof.len() < 32 || !proof.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("its proof isn't a nonce to check the new address against");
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

tokio::task_local! {
    /// The oldest sealing generation a request worked out a session's name clear under (sc-10145): set by
    /// [`named_clear`] inside [`one_request`], read by [`Link::peer`] and the waits.
    static NAMED_CLEAR: std::cell::Cell<Option<u64>>;
}

/// Runs `f` as one request: a session's name it works out clear holds what it sends to the generation of that moment,
/// so a node that began sealing in between sends none of it (sc-10145). Every entry point that works out names (the
/// local socket, the MCP server, plugins, pages, terminals) runs its requests in one.
pub async fn one_request<F: std::future::Future>(f: F) -> F::Output {
    // Boxed: a request's future (the local socket's) is large, and a scope around it inline overflows the stack.
    NAMED_CLEAR.scope(std::cell::Cell::new(None), Box::pin(f)).await
}

/// `f`, to spawn from a request, held to what the request worked out: a task it hands a name to sends it under the
/// same rule, however much later.
pub fn carry<F: std::future::Future>(f: F) -> impl std::future::Future<Output = F::Output> {
    let held = NAMED_CLEAR.try_with(std::cell::Cell::get).ok().flatten();
    NAMED_CLEAR.scope(std::cell::Cell::new(held), Box::pin(f))
}

/// The request in hand worked out a session's name clear under `generation` (read before it asked whether names are
/// sealed). Outside [`one_request`], nothing is held.
pub(crate) fn named_clear(generation: u64) {
    let _ = NAMED_CLEAR.try_with(|c| c.set(Some(c.get().map_or(generation, |g| g.min(generation)))));
}

impl Link {
    /// The name the control plane last welcomed this node by.
    pub async fn welcomed(&self) -> Option<String> {
        self.welcomed.lock().await.clone()
    }

    /// Whether the latest try to link was refused for this node's keys (see `key_refused`).
    pub fn key_refused(&self) -> bool {
        self.key_refused.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The control plane's commit, as it last welcomed this node (None from a plane that doesn't say).
    pub async fn plane_commit(&self) -> Option<String> {
        self.plane_commit.lock().await.clone()
    }

    /// Linked to `peer` (or not linked, with None), as the link task does, waking callers waiting for the link.
    #[cfg(test)]
    pub async fn set_peer_for_test(&self, peer: Option<Peer>) {
        let up = peer.is_some();
        *self.peer.lock().await = peer;
        if up {
            self.linked.notify_waiters();
        }
    }

    #[cfg(test)]
    pub async fn set_welcomed(&self, name: &str) {
        *self.welcomed.lock().await = Some(name.to_string());
    }

    /// The node began sealing session names: a request waiting for the link may name a session as it was named
    /// before, so it isn't sent ([`Link::peer_within`], sc-10036).
    pub fn began_sealing(&self) {
        self.sealing.store(true, std::sync::atomic::Ordering::SeqCst);
        self.sealed_generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    /// Whether the node began sealing names in this run ([`Link::began_sealing`]).
    pub fn sealing(&self) -> bool {
        self.sealing.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Whether the control plane last welcomed this node without sealing names ([`Link::welcomed_unsealed`]'s field).
    pub(crate) fn welcomed_unsealed(&self) -> bool {
        self.welcomed_unsealed.load(std::sync::atomic::Ordering::SeqCst)
    }

    #[cfg(test)]
    pub(crate) fn set_welcomed_unsealed(&self, unsealed: bool) {
        self.welcomed_unsealed.store(unsealed, std::sync::atomic::Ordering::SeqCst);
    }

    pub(crate) fn sealed_generation(&self) -> u64 {
        self.sealed_generation.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The generation a request is held to: the one it worked out a session's name clear under, if it did and that's
    /// older ([`named_clear`]), else `now`.
    fn held_to(now: u64) -> u64 {
        NAMED_CLEAR.try_with(std::cell::Cell::get).ok().flatten().map_or(now, |g| g.min(now))
    }

    /// The link, if it's up. None, as if it weren't, for a request that worked out a session's name clear before the
    /// node began sealing names (sc-10145): it mustn't send that name; asked again, it's worked out sealed.
    pub async fn peer(&self) -> Option<Peer> {
        let p = self.linked_peer().await?;
        let now = self.sealed_generation();
        (Self::held_to(now) == now).then_some(p)
    }

    async fn linked_peer(&self) -> Option<Peer> {
        self.peer.lock().await.clone().filter(|p| !p.is_closed())
    }

    /// The link once it's up, waiting until `until` for it: None if it isn't back by then.
    ///
    /// Refused if the node began sealing session names while it waited (the new link's control plane seals them,
    /// sc-10036): what's waiting may name a session by the tab it was worked out with, before, which the plane
    /// mustn't read. Asked again, it's worked out sealed.
    pub async fn peer_within(&self, until: tokio::time::Instant) -> Result<Option<Peer>, RpcError> {
        self.peer_within_since(until, Self::held_to(self.sealed_generation())).await
    }

    /// [`Link::peer_within`], refused if the node began sealing names since `sealed_before` (a request asked again
    /// keeps the generation it was first asked under).
    async fn peer_within_since(
        &self,
        until: tokio::time::Instant,
        sealed_before: u64,
    ) -> Result<Option<Peer>, RpcError> {
        loop {
            let linked = self.linked.notified();
            tokio::pin!(linked);
            linked.as_mut().enable();
            if let Some(p) = self.linked_peer().await {
                if self.sealed_generation() != sealed_before {
                    return Err(RpcError::not_here(
                        "session names became sealed on this fleet while this waited for the control plane, so it \
                         wasn't sent: it may name a session as it was named before. Try again",
                    ));
                }
                return Ok(Some(p));
            }
            let now = tokio::time::Instant::now();
            if now >= until {
                return Ok(None);
            }
            tokio::select! {
                _ = linked => {}
                _ = tokio::time::sleep((until - now).min(Duration::from_secs(1))) => {}
            }
        }
    }

    /// The link for a caller waiting on an answer (a command, an MCP tool call): now, or once it's back within
    /// [`CALL_WAIT`], so a control-plane restart doesn't fail the call (sc-9875). Past that, the control plane is
    /// unreachable, and the error says so, with why the last try to link failed.
    pub async fn peer_or_wait(&self, node: &str) -> Result<Peer, RpcError> {
        if let Some(p) = self.peer().await {
            return Ok(p);
        }
        tracing::info!("not linked to the control plane: waiting up to {}s for it", CALL_WAIT.as_secs());
        match self.peer_within(tokio::time::Instant::now() + CALL_WAIT).await? {
            Some(p) => Ok(p),
            None => Err(self.unreachable(node).await),
        }
    }

    /// The error for a control plane that wasn't back within [`CALL_WAIT`].
    async fn unreachable(&self, node: &str) -> RpcError {
        let why = self.last_error.lock().await.clone().map(|e| format!(": {e}")).unwrap_or_default();
        RpcError::not_here(format!(
            "the control plane is unreachable: {node} has had no link to it for {}s{why}. It may be restarting or \
             down; try again in a minute (`fleetlayer status` shows the link)",
            CALL_WAIT.as_secs()
        ))
    }

    /// Ask the control plane something safe to ask twice (a read, or a change that leaves the same state when
    /// repeated, such as a subscription), riding out a restart within [`CALL_WAIT`] (sc-9875): it waits for the link,
    /// and asks again over the new link when the old one closed before the answer. Any answer, a refusal included,
    /// comes back at once.
    pub async fn ask_again<P: serde::Serialize, R: serde::de::DeserializeOwned>(
        &self,
        node: &str,
        method: &str,
        params: &P,
    ) -> Result<R, RpcError> {
        let until = tokio::time::Instant::now() + CALL_WAIT;
        let sealed_before = Self::held_to(self.sealed_generation());
        loop {
            let Some(peer) = self.peer_within_since(until, sealed_before).await? else {
                return Err(self.unreachable(node).await);
            };
            match peer.request(method, params).await {
                Err(e) if e.code == fleetlayer_protocol::rpc::code::CLOSED && tokio::time::Instant::now() < until => {
                    tracing::info!(
                        method,
                        "the link closed before the control plane answered: asking again once it's back"
                    );
                }
                r => return r,
            }
        }
    }

    /// Ask the control plane, riding out a restart (sc-9348): while the node isn't linked, or the link closes before
    /// an answer, it waits for the link to come back and asks again, until [`RELINK_WAIT`] has passed since the first
    /// try; then it fails closed, as it did at once before. A request that simply goes unanswered within `each` is
    /// asked again only when `plane_only` (the control plane answers it alone, so silence means the control plane is
    /// stalled, as during a deploy); one that waits on another node (an open) fails then, so a machine asleep still
    /// fails fast. Any answer, a refusal included, comes back at once. Ask only what's safe to ask twice: the control
    /// plane answers a repeated check with the approval request already waiting, and an open nobody connects to
    /// lapses.
    pub async fn ask_through_restart<P: serde::Serialize, R: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        params: &P,
        each: Duration,
        plane_only: bool,
    ) -> Result<R, RpcError> {
        let until = tokio::time::Instant::now() + RELINK_WAIT;
        let sealed_before = Self::held_to(self.sealed_generation());
        loop {
            let Some(peer) = self.peer_within_since(until, sealed_before).await? else {
                return Err(RpcError::new(
                    fleetlayer_protocol::rpc::code::CLOSED,
                    format!("not linked to it, and it wasn't back within {}s", RELINK_WAIT.as_secs()),
                ));
            };
            match peer.request_within(method, params, each).await {
                Err(e) if tokio::time::Instant::now() < until && worth_asking_again(method, &e, plane_only) => {
                    tracing::info!(
                        method,
                        "the control plane didn't answer ({}): asking again once it's back",
                        e.message
                    );
                    if !peer.is_closed() {
                        // Linked but silent: a moment before asking again, so a stalled control plane isn't pressed.
                        tokio::time::sleep(Duration::from_secs(1).min(until - tokio::time::Instant::now())).await;
                    }
                }
                r => return r,
            }
        }
    }

    /// Send a notification to the control plane now, or hold it until the link is back.
    pub async fn send_or_hold(&self, method: &str, params: Value) {
        if let Some(peer) = self.peer().await
            && peer.notify(method, &params)
        {
            return;
        }
        let generation = Self::held_to(self.sealed_generation());
        let mut held = self.held.lock().await;
        if held.len() == HOLD_LIMIT {
            held.pop_front();
        }
        held.push_back((method.to_string(), params, generation));
    }

    async fn flush(&self, peer: &Peer) {
        let now = self.sealed_generation();
        let mut held = self.held.lock().await;
        let before = held.len();
        held.retain(|(_, _, g)| *g == now);
        if held.len() < before {
            tracing::info!(
                dropped = before - held.len(),
                "the node began sealing session names while these waited for the control plane: not sent, as they \
                 may name sessions in the clear"
            );
        }
        while let Some((m, p, g)) = held.pop_front() {
            if !peer.notify(&m, &p) {
                held.push_front((m, p, g));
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
    // When the node started or a link that worked last closed: for RELINK_WAIT after it, tries stay close together.
    let mut quiet_since = tokio::time::Instant::now();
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
                    quiet_since = tokio::time::Instant::now();
                    tracing::warn!("the control plane link closed; reconnecting");
                    break;
                }
                Err(e) => {
                    tracing::warn!(%url, "linking to the control plane: {e}");
                    *node.link.last_error.lock().await = Some(e.to_string());
                    node.link.key_refused.store(refused_for_keys(&e), std::sync::atomic::Ordering::Relaxed);
                }
            }
        }
        *node.link.peer.lock().await = None;
        backoff = next_backoff(wait_to_relink(&node.link, backoff).await, quiet_since.elapsed());
    }
}

/// The wait before the next try: kept to [`RESTART_BACKOFF`] for [`RELINK_WAIT`] after the node started or a link that
/// worked closed, and the plain doubling backoff after that.
fn next_backoff(backoff: Duration, since_quiet: Duration) -> Duration {
    if since_quiet < RELINK_WAIT { backoff.min(RESTART_BACKOFF) } else { backoff }
}

/// What a caller is told when [`Link::ask_through_restart`] fails: the control plane's own words for an answer it gave,
/// and that it couldn't be reached (and for how long it was waited for) otherwise.
pub fn failed(node: &str, e: RpcError) -> String {
    if e.code == fleetlayer_protocol::rpc::code::CLOSED {
        format!("{node} couldn't reach its control plane ({})", e.message)
    } else {
        e.message
    }
}

/// Whether a request that failed is worth asking again once the control plane is back: the link closed before an
/// answer, or (for what the control plane answers alone) no answer in time.
fn worth_asking_again(method: &str, e: &RpcError, plane_only: bool) -> bool {
    use fleetlayer_protocol::rpc::code;
    e.code == code::CLOSED
        || (plane_only
            && e.code == code::INTERNAL_ERROR
            && e.message.starts_with(&format!("{method} didn't answer within")))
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

/// Whether a delivery is the control plane's own word: an event, or a message no other node's session vouched for.
/// `vouched` is whether its sealed address passed [`crate::sealed_names::check_delivery`] and named its sender: the
/// sender's own node sealed that, while `from` alone is the plane's writing (sc-10854).
fn plane_words(node: &Node, r: &DeliverRequest, vouched: bool) -> bool {
    r.kind != ext::DeliveryKind::Message || !vouched || !crate::session_rules::from_session(node, &r.from)
}

async fn confirmed(node: &Node, url: &str) {
    *node.link.moved_to.lock().await = None;
    *node.link.url.lock().await = Some(url.to_string());
    // A plane the node doesn't trust can prove a move to an address of its own: followed until the node restarts, never
    // written into node.yaml, where it would last (sc-10787).
    if crate::hosted::untrusted(node) {
        crate::hosted::refuse_notice(
            node,
            "a lasting move",
            "the new address is used until the node restarts, and only the person writes control.url in node.yaml",
        );
        return;
    }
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
    // A chain invite in the token file: kept aside, leaving its join token (`chain_invite.rs`).
    crate::chain_invite::split_token_file(&node.home, &cfg.token_file)?;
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
            // wss:// trusts the built-in roots and the machine's own store (`tls.rs`), so a private CA works.
            None => tokio_tungstenite::connect_async_tls_with_config(req, None, false, Some(crate::tls::connector()))
                .await
                .map_err(anyhow::Error::from),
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
        // Everything this node sends the control plane passes here: no delivered secret leaves in it.
        let scrub = |frame: String| {
            if scrub_node.secrets.scrubber().finds(&frame) {
                let context = crate::secrets::frame_context(&frame);
                crate::secrets::scrub(&scrub_node, &frame, &context).into_owned()
            } else {
                frame
            }
        };
        write_frames(&mut sink, &mut out_rx, PING_EVERY, scrub).await;
    });
    let url = cfg.url.clone();
    let reader = tokio::spawn(async move {
        if read_frames(&mut stream, &in_tx, READ_DEADLINE).await == ReadEnd::Silent {
            tracing::warn!(%url, "nothing from the control plane for {}s; linking again", READ_DEADLINE.as_secs());
        }
    });
    let (peer, task) = fleetlayer_plugin::connect_frames(in_rx, out_tx, Arc::new(FromControl { node: node.clone() }));

    // The hello proves this node holds its sign key by signing the link's challenge (sc-10343). A control plane from
    // before challenges has none to give, and takes a hello without a proof.
    let sign_key_proof = match node.audit.sign_key() {
        Some(_) => match peer.request::<_, l::Challenge>(l::method::CHALLENGE, &serde_json::json!({})).await {
            Ok(c) => node.audit.sign_hello(&c.challenge, &node.public_key, &node.pq_public_key),
            Err(e) if e.code == fleetlayer_protocol::rpc::code::METHOD_NOT_FOUND => None,
            Err(e) => return Err(anyhow::Error::from(e)),
        },
        None => None,
    };
    let hello = Hello {
        protocol: fleetlayer_protocol::PROTOCOL,
        version: env!("CARGO_PKG_VERSION").into(),
        commit: fleetlayer_protocol::build::commit().map(String::from),
        machine: node.machine.clone(),
        user: node.user.clone(),
        public_key: node.public_key.clone(),
        pq_public_key: node.pq_public_key.clone(),
        windows: node.windows.watched(),
        capacity: Some(node.capacity.clone()).filter(|c| !c.is_empty()),
        sign_key: node.audit.sign_key(),
        sign_key_proof,
        sealed_names: crate::sealed_names::on(node),
        checks_session_rules: crate::seal_devices::pinned(node),
        sealed_transcripts: crate::sealed_transcripts::on(),
        contract: Some(fleetlayer_protocol::contract::get("link").offer()),
    };
    // Kept as the RpcError, so a refusal for the node's keys can be told apart (`Link::key_refused`).
    let welcome: Welcome = peer.request(l::method::HELLO, &hello).await.map_err(anyhow::Error::from)?;
    let agreed = accept_link(&welcome).map_err(|m| anyhow::anyhow!("{}", m.message("node", "control plane")))?;
    keep_link_pin(&node.home, &cfg.url, &agreed, jiff::Timestamp::now().as_second())?;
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
    *node.link.plane_commit.lock().await = welcome.plane_commit.clone().filter(|c| crate::update::commit_ok(c));
    let moving = node.link.moved_to.lock().await.clone();
    if let Some(m) = moving.filter(|m| m.url == cfg.url) {
        watch_confirmation(node.clone(), m);
    }
    // A new link may be to a control plane started with other settings (`sealed_names`): ask it afresh. One that seals
    // names says so in its welcome, so the first session report already goes without them.
    crate::sealed::forget_fleet();
    if welcome.sealed_names {
        crate::sealed_names::start(node);
    }
    node.link.welcomed_unsealed.store(!welcome.sealed_names, std::sync::atomic::Ordering::SeqCst);
    *node.link.peer.lock().await = Some(peer.clone());
    *node.link.last_error.lock().await = None;
    node.link.key_refused.store(false, std::sync::atomic::Ordering::Relaxed);
    node.link.linked.notify_waiters();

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
                        // A session being restarted isn't shown as ended (`restart.rs`).
                        let mut one = [crate::restart::shown(serde_json::to_value(&session).unwrap_or_default())];
                        crate::sealed_directory::add_entries(&node, &mut one).await;
                        let [session] = one;
                        peer.notify(l::method::SESSION, &SessionPush { session });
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

/// Send the link's frames as they come, each through `scrub`, and a WebSocket ping every `ping_every` between them,
/// until the frames end or the link fails. The pings' pongs are what [`read_frames`] hears from a control plane that
/// has nothing else to say, and they keep a proxy's idle timeout from closing the link.
async fn write_frames<S>(
    sink: &mut S,
    frames: &mut mpsc::Receiver<String>,
    ping_every: Duration,
    scrub: impl Fn(String) -> String,
) where
    S: futures::Sink<Message> + Unpin,
{
    let mut ping = tokio::time::interval_at(tokio::time::Instant::now() + ping_every, ping_every);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let message = tokio::select! {
            frame = frames.recv() => match frame {
                Some(frame) => Message::Text(scrub(frame).into()),
                None => return,
            },
            _ = ping.tick() => Message::Ping(Vec::new().into()),
        };
        if sink.send(message).await.is_err() {
            return;
        }
    }
}

async fn push_all(node: &Node, peer: &Peer) {
    let mut sessions: Vec<Value> = node
        .registry
        .all()
        .await
        .iter()
        .filter_map(|s| serde_json::to_value(s).ok())
        .map(crate::restart::shown)
        .collect();
    // With names sealed, each session's names go sealed beside them too (sc-9581, 2b).
    crate::sealed_directory::add_entries(node, &mut sessions).await;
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
            | l::method::PLANE_INIT
            | l::method::PLANE_STORAGE_KEY
            | l::method::TOKEN_ROTATE
    )
}

#[async_trait]
impl Handler for FromControl {
    async fn request(&self, _peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
        if self.node.signs_for_plane() && !signer_node_allows(method) {
            tracing::warn!(method, "refused a control plane request: this node holds the control plane signer");
            return Err(RpcError::refused(
                "this node holds the control plane signer: it serves only the signer's requests \
                    (docs/plane-identity.md)",
            ));
        }
        if let Some((target, detail)) = remote_action(method, &p) {
            self.node.audit.note("serve", &target, &detail);
        }
        match method {
            ext::method::PING => Ok(json!({})),
            l::method::SYNC_DELIVER => crate::sync::deliver(&self.node, params(p)?).await,
            l::method::SECRET_DELIVER => {
                Ok(serde_json::to_value(crate::secret_put::deliver(&self.node, params(p)?).await).unwrap_or_default())
            }
            l::method::TOKEN_ROTATE => {
                let file = self.node.control.as_ref().map(|c| c.token_file.as_path());
                crate::join::rotate(file, &params(p)?).map_err(RpcError::refused)?;
                Ok(json!({}))
            }
            l::method::CHAIN_NODE_PROOF => crate::chain_invite::prove(&self.node, params(p)?).await,
            l::method::PARSE => crate::parsers::serve(&self.node, params(p)?).await,
            l::method::TOOL_SERVE => crate::tools::serve(self.node.clone(), params(p)?).await,
            l::method::BROWSER_VIEW_SERVE => crate::browser_view::serve(self.node.clone(), params(p)?).await,
            l::method::PLUGIN_CALL_SERVE => crate::person_calls::serve(&self.node, params(p)?).await,
            l::method::TERMINAL_SERVE => crate::terminals::serve(self.node.clone(), params(p)?).await,
            l::method::COMMAND_SERVE => crate::commands::serve(self.node.clone(), params(p)?).await,
            l::method::PAGES_SERVE => crate::pages::serve(self.node.clone(), params(p)?).await,
            l::method::PLANE_CARD => crate::plane::card(&self.node, params(p)?).await,
            l::method::PLANE_JOIN => crate::plane::join(&self.node, params(p)?).await,
            l::method::PLANE_LINK_PROOF => crate::plane::link_proof(&self.node, params(p)?).await,
            l::method::PLANE_PEERS => crate::plane::peers(&self.node, params(p)?).await,
            l::method::PLANE_INIT => crate::plane::init(&self.node, params(p)?).await,
            l::method::PLANE_STORAGE_KEY => crate::plane::storage_key(&self.node, params(p)?).await,
            l::method::PAGES_CHAT_SERVE => crate::pages::chat_serve(&self.node, params(p)?).await,
            l::method::PAGES_EMAIL_SERVE => crate::pages::email_serve(&self.node, params(p)?).await,
            l::method::MAIL_SEND_SERVE => crate::pages::mail_serve(&self.node, params(p)?).await,
            l::method::SESSION_SERVE => crate::start::serve(&self.node, params(p)?).await,
            l::method::SESSION_ACT_SERVE => crate::act::serve(&self.node, params(p)?).await,
            l::method::SAY_OUTCOME => crate::act::say_outcomes(&self.node, params(p)?),
            l::method::INTERVIEW_END => answer(&crate::interview_end::end(&self.node, params(p)?).await?),
            l::method::TRANSCRIPT_SERVE => {
                let r: l::TranscriptServe = params(p)?;
                tracing::info!(session = %r.session, caller = %r.caller, "transcript read");
                crate::transcript_readers::check(&self.node, &r.caller, r.reader.as_ref(), r.shared).await?;
                // Sealed to the reader who asked, for this one request (sc-10323 step 2), when this node seals.
                let asker = crate::sealed_transcripts::Asker {
                    caller: &r.caller,
                    reader: r.reader.as_ref(),
                    shared: r.shared,
                    delegate: r.delegate,
                };
                let sealing = crate::sealed_transcripts::sealing(&self.node, asker, r.range.nonce.as_deref()).await?;
                let chunk = crate::transcripts::read_here(&self.node, &r.session, &r.range).await?;
                match sealing {
                    Some(s) => answer(&crate::sealed_transcripts::seal_page(&self.node, &s, &r.range, chunk).await?),
                    None => answer(&chunk),
                }
            }
            l::method::TRANSCRIPT_SEARCH_SERVE => {
                let r: l::TranscriptSearchServe = params(p)?;
                tracing::info!(caller = %r.caller, "transcript search");
                crate::transcript_readers::check(&self.node, &r.caller, r.reader.as_ref(), false).await?;
                let asker = crate::sealed_transcripts::Asker {
                    caller: &r.caller,
                    reader: r.reader.as_ref(),
                    shared: false,
                    delegate: r.delegate,
                };
                let sealing = crate::sealed_transcripts::sealing(&self.node, asker, r.query.nonce.as_deref()).await?;
                let mut hits = crate::transcripts::search_here(&self.node, &r.query).await?;
                if let Some(s) = sealing {
                    crate::sealed_transcripts::seal_hits(&self.node, &s, &r.query.text, &mut hits)?;
                }
                answer(&hits)
            }
            l::method::INSTRUCTIONS => crate::instructions::serve(&self.node, params(p)?).await,
            l::method::OWN_FILE_READ => crate::own_files::serve_read(&self.node, params(p)?),
            l::method::OWN_FILE_APPLY => crate::own_files::serve_apply(&self.node, params(p)?).await,
            // A catch-up is summary text the control plane would read as it is: none while summaries are sealed.
            l::method::CATCHUP if crate::sealed::sealing(&self.node) => Err(RpcError::refused(
                "summaries are sealed on this node, so it writes no catch-up for the control plane (docs/plugins/summaries.md)",
            )),
            l::method::CATCHUP => {
                crate::plane_limits::catchup(&self.node)?;
                self.node.ask_observer(ext::method::SUMMARY_CATCHUP, &p, Duration::from_secs(480)).await
            }
            l::method::RESOLVE => crate::sealed_names::resolve(&self.node, params(p)?).await,
            l::method::SESSION_TAB => crate::last_tabs::answer(&self.node, &p).await,
            l::method::DELIVER => {
                let mut r: DeliverRequest = params(p)?;
                let sealed = r.address.is_some();
                let wire_name = r.from.name.clone();
                // Whether the sender's own node vouched for it, in a sealed address checked here (sc-10854).
                let mut vouched = false;
                // A message by sealed address: only if the address was sealed for this very message (sc-9581).
                if let Some(raw) = r.address.take()
                    && let Some((name, label)) = {
                        let checked = crate::sealed_names::check_delivery(&self.node, &raw, &r).await?;
                        if let Some(t) = checked.text {
                            r.text = t;
                        }
                        checked.sender
                    }
                {
                    // The sender as its node sealed it: the plane saw only its session ID (step 2b-ii C2).
                    let sender_node = r.from.node.clone().unwrap_or_default();
                    let id = r.from.session_id.clone().unwrap_or_default();
                    r.from.label = crate::sealed_names::restore_label(&r.from.label, &id, &sender_node, &label);
                    r.from.name = Some(name);
                    vouched = true;
                }
                // the control plane says how long it still waits: nothing here outlasts it (sc-9944)
                let deadline = r.deadline_ms.map(|ms| tokio::time::Instant::now() + Duration::from_millis(ms));
                let session = crate::deliver::resolve_within(&self.node, &r.name, deadline).await?;
                // Rules for single sessions the plane left to this node (sc-10590): every message, and anything a sealed
                // address came with whatever kind the plane calls it, since only a session messaging another seals one
                // (sc-10962: a plane can't relabel a message as an event to skip them).
                if r.kind == ext::DeliveryKind::Message || vouched {
                    crate::session_rules::check(&self.node, &r, wire_name.as_deref(), &session, (vouched, sealed))
                        .await?;
                }
                // From a plane it doesn't trust, an event or a message no other node's session vouched for is the
                // plane's own word: framed as outside data with this node's own token (a token the plane chose could
                // be closed early inside the text), and never queued past a session waiting on its person (sc-10787).
                if crate::hosted::untrusted(&self.node) && plane_words(&self.node, &r, vouched) {
                    r.outside_data = true;
                    r.outside_token = None;
                    r.queue = false;
                }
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
                // A commit's summary: whatever GitHub still has going for it, which the subscription didn't wait for
                // (sc-11846), and how to.
                if r.subkind.as_deref() == Some("subscription.summary")
                    && let Some(key) = r.repeat_key.as_deref()
                    && let Some((repo, sha)) = crate::ci_check::commit_of(key)
                    && let Some(channel) =
                        key.strip_prefix("subscription:").and_then(|k| k.split_once(':')).map(|c| c.0)
                    && let Some(line) = crate::ci_check::still_running(channel, &repo, &sha).await
                {
                    text.push_str("\n\n");
                    text.push_str(&line);
                }
                // A child's notice its control plane couldn't quote the last message in: read here, as the parent. Not
                // from a plane the node doesn't trust, which names the child: it could have any session's last words
                // read into the parent's notice without the parent asking (sc-10787). The notice goes without them.
                if let Some(child) = r.child_last.as_deref().filter(|_| !crate::hosted::untrusted(&self.node)) {
                    let shown = match (&r.from.name, &r.from.node) {
                        (Some(n), Some(on)) => format!("{n}@{on}"),
                        _ => child.to_string(),
                    };
                    text = crate::child_last::add(&self.node, &session, child, &shown, text).await;
                }
                // Outside data framed here with a fresh token, or an event framed by the control plane with its own.
                let token = r.outside_token.clone().unwrap_or_else(crate::deliver::outside_token);
                let body = ext::message_body(&text, w, &token);
                let meta = (r.outside_token.is_some() || r.outside_data || r.untrusted_sender)
                    .then(|| ext::outside_meta(&token));
                let hold = crate::deliver::Hold { sealed, ..hold_for(&r, deadline) };
                let marks = crate::deliver::Marks {
                    untrusted: r.untrusted,
                    subkind: r.subkind,
                    queue: r.queue,
                    repeat_key: r.repeat_key,
                    reply_to: None,
                };
                let d = crate::deliver::build(&session, r.delivery_id, r.kind, marks, r.from, body, meta);
                answer(&crate::deliver::deliver(&self.node, &session, &d, r.queue, hold).await?)
            }
            l::method::EVENT_DELIVER => {
                let r: l::EventDeliverRequest = params(p)?;
                // The node's own subscription, for its pull request check: no plugin of that name runs.
                if r.plugin == crate::pr_check::PLUGIN {
                    crate::pr_check::on_event(self.node.clone(), &r.delivery).await;
                    return Ok(serde_json::json!({}));
                }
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
                tracing::warn!(
                    "ignored link/moved: this node holds the control plane signer, so its admin moves it by hand"
                );
            }
            return;
        }
        if method == l::method::MOVED {
            let Ok(m) = serde_json::from_value::<l::Moved>(p) else {
                tracing::warn!("ignored a link/moved it couldn't read");
                return;
            };
            let current = self.node.link.url().await.or_else(|| self.node.control.as_ref().map(|c| c.url.clone()));
            match follows_move(current.as_deref().unwrap_or(""), &m.url, &m.proof) {
                Ok(()) => {
                    tracing::info!(url = %m.url, "the control plane is moving; trying its new address once it shows the move's proof");
                    *self.node.link.moved_to.lock().await =
                        Some(Moving { url: m.url, proof: m.proof, since: std::time::Instant::now() });
                }
                Err(why) => tracing::warn!(url = %m.url, "ignored link/moved: {why}"),
            }
            return;
        }
        if method == l::method::FORM_TYPING {
            match serde_json::from_value::<fleetlayer_protocol::forms::FormTyping>(p) {
                Ok(t) => {
                    let node = self.node.clone();
                    tokio::spawn(async move { crate::forms::typing(&node, t).await });
                }
                Err(e) => tracing::warn!("a form_typing the node can't read: {e}"),
            }
            return;
        }
        if method == l::method::USAGE_PAUSED {
            match serde_json::from_value::<l::UsagePaused>(p) {
                Ok(u) => {
                    // Delivering takes a while: not on the link's reader. One release per session, side by side.
                    for id in self.node.holds.set(u.sessions).await {
                        tokio::spawn(crate::deliver::release_supervised(self.node.clone(), id));
                    }
                }
                Err(e) => tracing::warn!("a usage pause list the node can't read: {e}"),
            }
            return;
        }
        if method == l::method::OUTSIDE_AGENTS {
            let list = p["addresses"].as_array().map(|a| {
                a.iter().filter_map(|v| v.as_str()).map(str::to_lowercase).collect::<std::collections::HashSet<_>>()
            });
            match list {
                Some(l) => *self.node.outside_agents.lock().unwrap_or_else(|e| e.into_inner()) = l,
                None => tracing::warn!("an outside agents list the node can't read"),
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
                Ok(n) => {
                    if crate::window::takes_from_plane(&self.node, &n) {
                        drop(tokio::spawn(crate::window::notice(self.node.clone(), n)));
                    }
                }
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

/// Requests another party makes of this node that act on its sessions or hand data out, journaled for the audit log
/// (sc-9601) as they arrive: the method, and only the fields that say who asked and of what (never a message's text,
/// a transcript, a file's content or a hash of them). Tool calls, commands, session starts and bundles are recorded
/// where they happen instead.
fn remote_action(method: &str, p: &Value) -> Option<(String, String)> {
    const NOTED: &[&str] = &[
        l::method::TERMINAL_SERVE,
        l::method::PAGES_SERVE,
        l::method::SESSION_ACT_SERVE,
        l::method::TRANSCRIPT_SERVE,
        l::method::TRANSCRIPT_SEARCH_SERVE,
        l::method::OWN_FILE_READ,
        l::method::OWN_FILE_APPLY,
        l::method::CATCHUP,
        l::method::DELIVER,
        l::method::EVENT_DELIVER,
    ];
    const FIELDS: &[&str] = &[
        "caller", "session", "name", "tab", "from", "kind", "plugin", "path", "action", "id", "mode", "space",
        "source", "command",
    ];
    if !NOTED.contains(&method) {
        return None;
    }
    let short = |v: &Value| match v {
        Value::String(s) if s.len() <= 200 => Some(v.clone()),
        Value::Number(_) | Value::Bool(_) => Some(v.clone()),
        _ => None,
    };
    let mut picked = serde_json::Map::new();
    for f in FIELDS {
        match p.get(*f) {
            // An object (a message's sender, an action like `{"close": …}`): its short values, one level down, and
            // the names of the rest.
            Some(Value::Object(o)) => {
                for (k, v) in o {
                    picked.insert(format!("{f}.{k}"), short(v).unwrap_or_else(|| Value::String("…".into())));
                }
            }
            Some(v) => {
                if let Some(v) = short(v) {
                    picked.insert((*f).to_string(), v);
                }
            }
            None => {}
        }
    }
    Some((format!("link:{method}"), Value::Object(picked).to_string()))
}

/// How a delivery from the control plane meets a usage hold. Only the control plane's own usage notices pass: they come
/// over this link, never from anything on this node, and carry a mark no sender can choose. A subkind is the sender's
/// (a session on another node, a service, an event's kind), so it never decides (sc-10032).
fn hold_for(r: &DeliverRequest, deadline: Option<tokio::time::Instant>) -> crate::deliver::Hold {
    crate::deliver::Hold { pass: r.usage_notice, sealed: false, repeat_key: r.repeat_key.clone(), deadline }
}

/// Checks the `link` version the control plane settled on. One from before contracts answers without one: that's link
/// 1, which this node still speaks while `oldest` is 1.
fn accept_link(
    welcome: &Welcome,
) -> Result<fleetlayer_protocol::contract::Agreed, fleetlayer_protocol::contract::Mismatch> {
    use fleetlayer_protocol::contract;
    let before = contract::Answer { name: "link".into(), version: 1, capabilities: vec![], deprecations: vec![] };
    contract::get("link").accept(welcome.contract.as_ref().unwrap_or(&before))
}

/// Why the node last refused its control plane as a downgrade, until it links again: a problem on the node's heartbeat,
/// so it fails its health check and an agent hears it.
static PIN_REFUSAL: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

pub fn pin_problem() -> Option<String> {
    PIN_REFUSAL.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Keeps the link version and protections this node agreed with the control plane at `url`, and refuses a link that
/// agrees less than before (`~/.local/state/fleetlayer/link-pins.json`, docs/compatibility.md): neither a plane talked
/// down to an older handshake nor one without a protection it had gets this node's sessions. A pin settles for a day
/// before it's enforced, and this build is held only to what it speaks, so rollbacks on either side still link. Keyed
/// by the plane's address: a plane that moves starts unpinned.
fn keep_link_pin(
    home: &std::path::Path,
    url: &str,
    agreed: &fleetlayer_protocol::contract::Agreed,
    now: i64,
) -> anyhow::Result<()> {
    use fleetlayer_protocol::contract::{self, Pin};
    use std::collections::BTreeMap;
    let path = home.join(".local/state/fleetlayer/link-pins.json");
    let mut pins: BTreeMap<String, Pin> = match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
            // Unreadable: start again rather than keep the node off its plane (only this node's user can write it).
            tracing::warn!("{}: {e}; starting the link pins afresh", path.display());
            BTreeMap::new()
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
        Err(e) => anyhow::bail!("{}: {e}", path.display()),
    };
    let refused = |why: Option<String>| *PIN_REFUSAL.lock().unwrap_or_else(|e| e.into_inner()) = why;
    match contract::get("link").check_pin(pins.get(url), agreed, "control plane", now) {
        Ok(pin) => {
            refused(None);
            if pins.get(url) != Some(&pin) {
                pins.insert(url.to_string(), pin);
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                let tmp = path.with_extension("json.tmp");
                std::fs::write(&tmp, serde_json::to_string_pretty(&pins)? + "\n")?;
                std::fs::rename(&tmp, &path)?;
            }
            Ok(())
        }
        Err(why) => {
            tracing::warn!(%url, "{why}");
            let why = format!(
                "{why}. If the control plane at {url} was rolled back on purpose, take its entry out of {} to link to \
                 it again",
                path.display()
            );
            refused(Some(why.clone()));
            anyhow::bail!(why)
        }
    }
}

/// Whether a failed try to link was the control plane refusing this node's keys (sc-10329), as its hello's RpcError
/// says (kept typed through `connect_once`).
fn refused_for_keys(e: &anyhow::Error) -> bool {
    e.downcast_ref::<RpcError>().is_some_and(RpcError::is_key_refusal)
}

#[cfg(test)]
mod tests {
    /// A node keeps what it agreed with each plane, and refuses one that later agrees less.
    #[test]
    fn the_node_pins_the_link_it_agreed_and_refuses_less() {
        use fleetlayer_protocol::contract::{Agreed, PIN_SETTLES};
        let home = tempfile::tempdir().unwrap();
        let agreed = |caps: &[&str]| Agreed {
            version: 1,
            capabilities: caps.iter().map(|c| c.to_string()).collect(),
            deprecations: vec![],
        };
        let url = "wss://plane.example/v1/link";
        let (t0, later) = (1_000_000, 1_000_000 + PIN_SETTLES);
        super::keep_link_pin(home.path(), url, &agreed(&["sealed-names", "send-left"]), t0).unwrap();
        super::keep_link_pin(home.path(), url, &agreed(&["sealed-names"]), later).unwrap();
        let e = super::keep_link_pin(home.path(), url, &agreed(&["send-left"]), later).unwrap_err().to_string();
        assert!(e.contains("sealed-names") && e.contains("link-pins.json"), "{e}");
        assert!(super::pin_problem().is_some_and(|p| p.contains("downgrade")), "a problem on the heartbeat");
        super::keep_link_pin(home.path(), url, &agreed(&["sealed-names"]), later).unwrap();
        assert!(super::pin_problem().is_none(), "gone once it links again");
        super::keep_link_pin(home.path(), "wss://another.example/v1/link", &agreed(&[]), later).unwrap();
        // A file it can't read doesn't keep the node off its plane.
        std::fs::write(home.path().join(".local/state/fleetlayer/link-pins.json"), "not json").unwrap();
        super::keep_link_pin(home.path(), url, &agreed(&[]), later).unwrap();
    }

    /// A hello refused for the node's keys is told apart through the link's error; any other refusal, or a failure
    /// that isn't the plane's answer, isn't (sc-10329).
    #[test]
    fn a_refusal_for_the_nodes_keys_is_told_apart() {
        use fleetlayer_protocol::rpc::RpcError;
        assert!(super::refused_for_keys(&anyhow::Error::from(RpcError::key_refused("a different sign key"))));
        assert!(!super::refused_for_keys(&anyhow::Error::from(RpcError::refused("a different sign key"))));
        assert!(!super::refused_for_keys(&anyhow::anyhow!("connection refused")));
    }

    /// A control plane from before contracts answers without one, which is link 1; an answer outside what the node
    /// offered is refused with a message saying which side to upgrade.
    #[test]
    fn the_node_checks_the_link_version_the_plane_settled_on() {
        use fleetlayer_protocol::contract::Answer;
        let welcome = |contract: Option<Answer>| fleetlayer_protocol::link::Welcome {
            node: "n".into(),
            sealed_names: false,
            plane_version: None,
            plane_commit: None,
            contract,
        };
        assert_eq!(super::accept_link(&welcome(None)).unwrap().version, 1);
        let far = Answer { name: "link".into(), version: 99, capabilities: vec![], deprecations: vec![] };
        let m = super::accept_link(&welcome(Some(far))).unwrap_err();
        assert!(
            m.message("node", "control plane").contains("Upgrade this node"),
            "{}",
            m.message("node", "control plane")
        );
    }

    /// A delivery passes a usage hold by the control plane's usage-notice mark alone, whatever its subkind says
    /// (sc-10032): a sender naming `usage.resumed`, or a usage channel event, is held like any other message.
    #[test]
    fn only_the_usage_notice_mark_passes_a_hold() {
        use super::*;
        let delivery = |subkind: &str, usage_notice: bool| -> DeliverRequest {
            serde_json::from_value(serde_json::json!({
                "name": "s1", "deliveryId": "d", "kind": "message", "subkind": subkind,
                "from": {"label": "someone"}, "text": "carry on", "usageNotice": usage_notice,
            }))
            .unwrap()
        };
        assert!(!hold_for(&delivery("usage.resumed", false), None).pass);
        assert!(!hold_for(&delivery("usage.ok", false), None).pass);
        assert!(hold_for(&delivery("usage.paused", true), None).pass);
    }

    /// sc-10787: an event, or a message no other node's session vouched for in a sealed address, is the plane's own word.
    #[test]
    fn the_planes_own_words_are_events_and_messages_from_no_session() {
        use super::*;
        let dir = tempfile::tempdir().unwrap();
        let node = crate::Node::for_test(dir.path());
        let delivery = |kind: &str, from: serde_json::Value| -> DeliverRequest {
            serde_json::from_value(serde_json::json!({
                "name": "s1", "deliveryId": "d", "kind": kind, "from": from, "text": "hi",
            }))
            .unwrap()
        };
        let session = serde_json::json!({"label": "w", "name": "worker", "node": "build", "sessionId": "1"});
        assert!(!plane_words(&node, &delivery("message", session.clone()), true));
        // sc-10854: the same `from` with no checked sealed address is only the plane's writing.
        assert!(plane_words(&node, &delivery("message", session.clone()), false), "a forged from without an address");
        assert!(plane_words(&node, &delivery("event", session), true));
        let person = serde_json::json!({"label": "Nathan", "name": "person:nathan"});
        assert!(plane_words(&node, &delivery("message", person), true));
        let own = serde_json::json!({"label": "w", "name": "worker", "node": "n", "sessionId": "1"});
        assert!(
            plane_words(&node, &delivery("message", own), true),
            "this node's own sessions don't come through the control plane"
        );
    }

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
            l::method::PLANE_INIT,
            l::method::PLANE_STORAGE_KEY,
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
            l::method::BROWSER_VIEW_SERVE,
            l::method::PAGES_SERVE,
            l::method::PAGES_CHAT_SERVE,
            l::method::PAGES_EMAIL_SERVE,
            l::method::MAIL_SEND_SERVE,
            l::method::TRANSCRIPT_SERVE,
            l::method::TRANSCRIPT_SEARCH_SERVE,
            l::method::OWN_FILE_READ,
            l::method::OWN_FILE_APPLY,
            l::method::SYNC_DELIVER,
            l::method::SECRET_DELIVER,
            l::method::DELIVER,
            l::method::PARSE,
            l::method::INSTRUCTIONS,
            l::method::CATCHUP,
        ] {
            assert!(!signer_node_allows(m), "{m}");
        }
    }

    /// For two minutes after the node starts (or a link that worked closes), tries stay at most 3 s apart: a control
    /// plane starting beside the node is found within seconds of listening, not at a doubled try half a minute in
    /// (sc-9551). After that the backoff doubles to its cap as before.
    #[test]
    fn tries_stay_close_together_after_the_node_starts() {
        let mut backoff = Duration::from_secs(1);
        let mut waited = Duration::ZERO;
        let listening = Duration::from_secs(16);
        while waited < listening {
            waited += backoff;
            backoff = next_backoff((backoff * 2).min(MAX_BACKOFF), waited);
        }
        assert!(waited < listening + RESTART_BACKOFF, "linked {waited:?} in, {listening:?} after it listened");
        assert_eq!(next_backoff(Duration::from_secs(16), RELINK_WAIT), Duration::from_secs(16));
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
        assert!(follows_move("ws://127.0.0.1:7600/v1/link", "ws://10.0.0.5:7600/v1/link", &proof).is_ok());
        assert!(follows_move("ws://127.0.0.1:7600/v1/link", "wss://c.example/v1/link", &proof).is_ok());
        assert!(follows_move("wss://c.example/v1/link", "ws://10.0.0.5:7600/v1/link", &proof).is_err());
        assert!(follows_move("ws://a/v1/link", "http://b/v1/link", &proof).is_err());
        assert!(follows_move("ws://a/v1/link", "ws://b/v1/link", "").is_err());
        assert!(follows_move("ws://a/v1/link", "ws://b/v1/link", "short").is_err());
        assert!(follows_move("ws://a/v1/link", "ws://b/v1/link", &"z&x=".repeat(12)).is_err(), "hex only");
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
    fn the_deadline_outlasts_two_missed_pongs() {
        // The node pings every 15 s: three rounds gone without a word means the link is dead, not slow.
        assert!(READ_DEADLINE >= PING_EVERY * 3);
        assert!(READ_DEADLINE <= Duration::from_secs(60), "a dead link is noticed within a minute");
    }

    /// A control plane with nothing to say still answers the node's pings, which keeps the link past its read
    /// deadline; one that stops answering is dropped at the deadline.
    #[tokio::test]
    async fn the_nodes_own_pings_keep_a_quiet_link_alive() {
        crate::test_watchdog::watch();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            // Reading answers each ping with a pong, as the control plane's WebSocket does; it sends nothing else.
            tokio::select! {
                _ = async { while let Some(Ok(_)) = ws.next().await {} } => {}
                _ = stop_rx => {}
            }
            // Then it stops reading, so pings go unanswered, without closing: a path that died.
            tokio::time::sleep(Duration::from_secs(30)).await;
            drop(ws);
        });
        let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/v1/link")).await.unwrap();
        let (mut sink, mut stream) = ws.split();
        let (_out_tx, mut out_rx) = mpsc::channel::<String>(8);
        let pinging =
            tokio::spawn(async move { write_frames(&mut sink, &mut out_rx, Duration::from_millis(100), |f| f).await });
        let (tx, _rx) = mpsc::channel(8);
        let started = std::time::Instant::now();
        let stopping = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            let _ = stop_tx.send(());
        });
        let end = read_frames(&mut stream, &tx, Duration::from_millis(400)).await;
        assert_eq!(end, ReadEnd::Silent);
        let took = started.elapsed();
        assert!(took >= Duration::from_millis(1500), "pongs kept it alive while the control plane read: {took:?}");
        assert!(took < Duration::from_secs(5), "{took:?}");
        pinging.abort();
        stopping.abort();
        server.abort();
    }

    struct Nothing;
    #[async_trait]
    impl Handler for Nothing {
        async fn request(&self, _peer: &Peer, _method: &str, _p: Value) -> Result<Value, RpcError> {
            Err(RpcError::method_not_found("nothing here"))
        }
    }

    /// A control plane that allows every check, and refuses anything else.
    struct Allows;
    #[async_trait]
    impl Handler for Allows {
        async fn request(&self, _peer: &Peer, method: &str, _p: Value) -> Result<Value, RpcError> {
            match method {
                l::method::COMMAND_CALL => Ok(json!({"decision": "allowed", "reason": "ok"})),
                _ => Err(RpcError::refused("not for you")),
            }
        }
    }

    /// The node's end of a link to a control plane answering as `plane` does.
    fn plane<H: Handler>(plane: H) -> Peer {
        let (a, b) = tokio::io::duplex(64 * 1024);
        let (ar, aw) = tokio::io::split(a);
        let (br, bw) = tokio::io::split(b);
        let (node_end, _) = fleetlayer_plugin::connect(ar, aw, Arc::new(Nothing));
        let (plane_end, _) = fleetlayer_plugin::connect(br, bw, Arc::new(plane));
        std::mem::forget(plane_end);
        node_end
    }

    /// sc-12802: the plane's list of outside agents replaces the node's, in lower case, and a list it can't read
    /// leaves the one it had.
    #[tokio::test]
    async fn the_planes_outside_agents_replace_the_nodes_list() {
        let dir = tempfile::tempdir().unwrap();
        let node = crate::Node::for_test(dir.path());
        let h = FromControl { node: node.clone() };
        let peer = plane(Nothing);
        h.notification(&peer, l::method::OUTSIDE_AGENTS, json!({"addresses": ["Kiwi@Muse", "x@y"]})).await;
        h.notification(&peer, l::method::OUTSIDE_AGENTS, json!({"addresses": ["kiwi@muse"]})).await;
        h.notification(&peer, l::method::OUTSIDE_AGENTS, json!({"addresses": 3})).await;
        let list = node.outside_agents.lock().unwrap().clone();
        assert_eq!(list, ["kiwi@muse".to_string()].into_iter().collect());
    }

    /// sc-10036: a request that waited for the link while the node began sealing names isn't sent (it may name a
    /// session by its tab, worked out before); one asked afresh goes.
    #[tokio::test]
    async fn a_request_that_waited_while_names_became_sealed_isnt_sent() {
        crate::test_watchdog::watch();
        let link = Arc::new(Link::default());
        let asking = {
            let link = link.clone();
            tokio::spawn(async move { link.ask_again::<_, Value>("home", l::method::COMMAND_CALL, &json!({})).await })
        };
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!asking.is_finished(), "it waits for the link");
        // The new control plane seals names: the node begins sealing before the link is up, as its welcome does.
        link.began_sealing();
        link.set_peer_for_test(Some(plane(Allows))).await;
        let e = tokio::time::timeout(Duration::from_secs(5), asking).await.unwrap().unwrap().unwrap_err();
        assert!(e.message.contains("became sealed"), "{}", e.message);
        let got = link.ask_again::<_, Value>("home", l::method::COMMAND_CALL, &json!({})).await.unwrap();
        assert_eq!(got["decision"], "allowed", "asked again, it goes");

        // Asked once over a link that then closed: asked again over the new link only if the node didn't begin sealing
        // in between, whenever it loops round.
        use tokio::io::AsyncBufReadExt;
        let (a, b) = tokio::io::duplex(64 * 1024);
        let (ar, aw) = tokio::io::split(a);
        let (going, _) = fleetlayer_plugin::connect(ar, aw, Arc::new(Nothing));
        link.set_peer_for_test(Some(going)).await;
        let asking = {
            let link = link.clone();
            tokio::spawn(async move { link.ask_again::<_, Value>("home", l::method::COMMAND_CALL, &json!({})).await })
        };
        let mut old = tokio::io::BufReader::new(b);
        let mut line = String::new();
        old.read_line(&mut line).await.unwrap();
        link.began_sealing();
        link.set_peer_for_test(Some(plane(Allows))).await;
        drop(old);
        let e = tokio::time::timeout(Duration::from_secs(5), asking).await.unwrap().unwrap().unwrap_err();
        assert!(e.message.contains("became sealed"), "{}", e.message);
    }

    /// sc-10145, the gap hosted sync's model found in sc-10036: a request worked out a session's name clear while the
    /// link was down, and the welcome (which began sealing) came before the request reached the link, so it never
    /// waited. It isn't sent, by `peer()`, any wait, or a task it handed the name to; held notifications made before
    /// aren't flushed; a new request goes.
    #[tokio::test]
    async fn a_name_worked_out_before_the_node_began_sealing_isnt_sent() {
        crate::test_watchdog::watch();
        let link = Arc::new(Link::default());
        link.send_or_hold("fleetlayer/test", json!({"tab": "review"})).await;
        one_request(async {
            named_clear(link.sealed_generation());
            link.began_sealing();
            link.set_peer_for_test(Some(plane(Allows))).await;
            assert!(link.peer().await.is_none(), "as if there were no link");
            let e = link.ask_again::<_, Value>("home", l::method::COMMAND_CALL, &json!({})).await.unwrap_err();
            assert!(e.message.contains("became sealed"), "{}", e.message);
            let later = tokio::spawn(carry({
                let link = link.clone();
                async move { link.peer().await.is_none() }
            }));
            assert!(later.await.unwrap(), "a task it handed the name to doesn't send it either");
        })
        .await;
        assert!(link.peer().await.is_some(), "outside that request, the link is there");
        let got = one_request(link.ask_again::<_, Value>("home", l::method::COMMAND_CALL, &json!({}))).await.unwrap();
        assert_eq!(got["decision"], "allowed", "asked again, it goes");
        let (a, b) = tokio::io::duplex(64 * 1024);
        let (ar, aw) = tokio::io::split(a);
        let (peer, _) = fleetlayer_plugin::connect(ar, aw, Arc::new(Nothing));
        link.flush(&peer).await;
        assert!(link.held.lock().await.is_empty());
        let mut far = tokio::io::BufReader::new(b);
        let mut line = String::new();
        use tokio::io::AsyncBufReadExt;
        let read = tokio::time::timeout(Duration::from_millis(300), far.read_line(&mut line)).await;
        assert!(read.is_err(), "the held notification from before sealing is dropped, not sent: {line}");
        // A name worked out after sealing began holds nothing back, and what's held now is flushed.
        one_request(async {
            named_clear(link.sealed_generation());
            assert!(link.peer().await.is_some());
        })
        .await;
        link.held.lock().await.push_back(("fleetlayer/test".into(), json!({"n": 2}), link.sealed_generation()));
        link.flush(&peer).await;
        let read = tokio::time::timeout(Duration::from_secs(5), far.read_line(&mut line)).await;
        assert!(read.is_ok() && line.contains("\"n\":2"), "{line}");
    }

    /// sc-10145: from the moment the node begins sealing, it seals, before and without the flag file; and a request
    /// that worked out a session's name clear (by the real naming code) isn't sent after.
    #[tokio::test]
    async fn sealing_holds_from_the_moment_it_begins() {
        crate::test_watchdog::watch();
        let home = tempfile::tempdir().unwrap();
        let node = crate::Node::for_test(home.path());
        assert!(!crate::sealed_names::on(&node));
        one_request(async {
            assert!(!crate::sealed_names::on_for_request(&node), "names in the clear: held to now");
            node.link.began_sealing();
            assert!(crate::sealed_names::on(&node), "sealed in memory, no flag file written");
            node.link.set_peer_for_test(Some(plane(Allows))).await;
            assert!(node.link.peer().await.is_none(), "what it named before isn't sent");
        })
        .await;
        assert!(one_request(node.link.peer()).await.is_some(), "a new request goes");
    }

    /// sc-9348: a check asked while the control plane restarts (it took the request and went away, then the link was
    /// down for a while) is asked again once it's back, and answered; nothing fails meanwhile.
    #[tokio::test]
    async fn a_check_waits_out_a_control_plane_restart() {
        crate::test_watchdog::watch();
        use tokio::io::AsyncBufReadExt;
        let link = Arc::new(Link::default());
        let (a, b) = tokio::io::duplex(64 * 1024);
        let (ar, aw) = tokio::io::split(a);
        let (going, _) = fleetlayer_plugin::connect(ar, aw, Arc::new(Nothing));
        link.set_peer_for_test(Some(going)).await;
        let asking = {
            let link = link.clone();
            tokio::spawn(async move {
                link.ask_through_restart::<_, Value>(l::method::COMMAND_CALL, &json!({}), Duration::from_secs(20), true)
                    .await
            })
        };
        // The old control plane reads the request and stops; the link is down.
        let mut old = tokio::io::BufReader::new(b);
        let mut line = String::new();
        old.read_line(&mut line).await.unwrap();
        assert!(line.contains(l::method::COMMAND_CALL), "{line}");
        drop(old);
        link.set_peer_for_test(None).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!asking.is_finished(), "it waits for the control plane to come back");
        // The new one links: the check is asked again there.
        link.set_peer_for_test(Some(plane(Allows))).await;
        let got = tokio::time::timeout(Duration::from_secs(5), asking).await.unwrap().unwrap().unwrap();
        assert_eq!(got["decision"], "allowed");
        // An answer, even a refusal, comes back at once and isn't asked again.
        let e = link.ask_through_restart::<_, Value>("link/other", &json!({}), Duration::from_secs(20), true).await;
        assert_eq!(e.unwrap_err().message, "not for you");
    }

    /// It fails closed once RELINK_WAIT has passed with no link, and an open (which waits on another node) that
    /// simply goes unanswered isn't asked again, so a machine asleep still fails fast.
    #[tokio::test(start_paused = true)]
    async fn it_fails_closed_after_the_wait_and_doesnt_retry_a_silent_open() {
        crate::test_watchdog::watch();
        let link = Link::default();
        let started = tokio::time::Instant::now();
        let e = link
            .ask_through_restart::<_, Value>(l::method::COMMAND_CALL, &json!({}), Duration::from_secs(20), true)
            .await
            .unwrap_err();
        assert_eq!(e.code, fleetlayer_protocol::rpc::code::CLOSED);
        assert!(e.message.contains("wasn't back within 120s"), "{}", e.message);
        assert!(started.elapsed() >= RELINK_WAIT && started.elapsed() < RELINK_WAIT + Duration::from_secs(2));
        assert!(failed("box", e).starts_with("box couldn't reach its control plane"));

        // A control plane that reads requests and never answers.
        let (a, b) = tokio::io::duplex(64 * 1024);
        let (ar, aw) = tokio::io::split(a);
        let (silent, _) = fleetlayer_plugin::connect(ar, aw, Arc::new(Nothing));
        let _kept = b;
        link.set_peer_for_test(Some(silent)).await;
        let started = tokio::time::Instant::now();
        let e = link
            .ask_through_restart::<_, Value>(l::method::TOOL_OPEN, &json!({}), Duration::from_secs(30), false)
            .await
            .unwrap_err();
        assert!(e.message.contains("didn't answer within 30s"), "{}", e.message);
        assert!(started.elapsed() < Duration::from_secs(31), "asked once");
        // A check the control plane answers alone is asked again until the wait is up.
        let started = tokio::time::Instant::now();
        let e = link
            .ask_through_restart::<_, Value>(l::method::COMMAND_CALL, &json!({}), Duration::from_secs(20), true)
            .await
            .unwrap_err();
        assert!(e.message.contains("didn't answer within 20s"), "{}", e.message);
        assert!(started.elapsed() >= RELINK_WAIT, "asked until the wait was up: {:?}", started.elapsed());
    }
}
