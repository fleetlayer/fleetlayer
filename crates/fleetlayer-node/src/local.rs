//! The node's local socket (mode 0600, in a 0700 directory): the `fleetlayer` CLI talks to the node here, with the
//! same JSON-RPC as plugins use.
//!
//! Methods:
//! - `node/status` → the node's name, machine, version and plugins.
//! - `node/sessions` → every session the node knows.
//! - `node/services` → `{services: [{plugin, name, url, health?, hosts}]}`: the HTTP services its plugins announced.
//! - `node/readings` `{kinds}` → `{readings}`: the newest of each kind from every node this one may read.
//! - `node/transcript_search` `{text, limit?, perSession?, on?, all?, caller?}` → `TranscriptHits`: every transcript
//!   here, or on `on` through the control plane, searched for `text`; with `all`, every node's at once through the
//!   control plane, as one search (`{hits: [{node, …}], missing, partial?, indexing?}`).
//! - `node/session_handoff` `{from?, to, note?, tab?, cwd?, harness?, prompt?, model?, effort?, manager?, why?, caller?}` →
//!   `HandoffStarted`: a new session on `to` takes over `from`'s work (the caller when absent), through the control
//!   plane, which keeps the note; `node/handoff_get` `{id, why?, caller?}` → `Handoff`: one, with its note.
//! - `node/session_open` `{tab?, cwd?, harness?, prompt?, resume?, model?, effort?, manager?, on?, why?, caller?}` → `SessionStarted`: start or
//!   resume a session here or on node `on` (`crate::start`).
//! - `node/session_close` `{to, why?, caller?}`, `node/session_answer` `{to, prompt, answers, why?, caller?}` and
//!   `node/session_command` `{to, command, why?, caller?}` → `SessionActed`: close a session, answer the prompt it's
//!   blocked on, or type an allowlisted slash command into it, here or on another node (`crate::act`).
//! - `node/role_activate` `{role, for, why?, caller?}`, `node/role_deactivate` `{role, caller?}` → `RoleActivated`;
//!   `node/role_list` `{caller?}` → `RoleWindows`: role windows, through the control plane (`crate::window`).
//! - `node/share` `{page? | to?, action, with?, until?, why?, chat?, edit?, agents?, caller?}`: share a page or a
//!   session, stop, or list shares, through the control plane (`crate::pages::share`).
//! - `node/host_ask` `{to, why}` → `AccessDecision`: ask the control plane whether this node (`-@<node>`) may connect
//!   to `host:<name>[:<port>]`, filing an approval request in its own name (`fleetlayer-egress ask`, `docs/egress.md`).
//! - `node/inbox` `{after?, wait?, caller}` → `InboxPage`, `node/session_report` `{status, note?, caller}` → `{}`: what reached
//!   the calling session, for an agent that reads its own messages (`fleetlayer inbox`), and how it says it is. Only
//!   for a session whose harness plugin says `inbox`.
//! - `_fleetlayer.dev/message/send` `{to, text, caller?: {sessionId?, address?}}` → `{via}`.
//!
//! Only the node's own Unix user can open the socket, so the caller's claim about which session it runs in
//! (`caller`, from the session's environment) is trusted the way the user's own shell is: any process of that user
//! could claim it.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use fleetlayer_plugin::{Handler, Peer, answer, params};
use fleetlayer_protocol::ext::{self, From};
use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::RpcError;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::net::UnixListener;

use crate::Node;

/// Serve the node's socket, already claimed (`socket::claim`).
pub async fn serve(node: Arc<Node>, listener: std::os::unix::net::UnixListener, path: &Path) -> anyhow::Result<()> {
    let listener = UnixListener::from_std(listener)?;
    tracing::info!(socket = %path.display(), "local socket listening");
    loop {
        let (stream, _) = listener.accept().await?;
        let (r, w) = stream.into_split();
        let (_peer, _task) = fleetlayer_plugin::connect(r, w, Arc::new(Local { node: node.clone() }));
    }
}

struct Local {
    node: Arc<Node>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Caller {
    session_id: Option<String>,
    address: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Send {
    to: String,
    text: String,
    #[serde(default)]
    why: Option<String>,
    caller: Option<Caller>,
    /// Who's sending, when the caller isn't one of this node's sessions (a service on the machine): shown as
    /// "<from> (<node>)". Access control still sees `-@<node>`.
    #[serde(default)]
    from: Option<String>,
    /// The text is outside data (an email, a web page): the recipient gets it marked untrusted.
    #[serde(default)]
    untrusted: bool,
    #[serde(default)]
    subkind: Option<String>,
    /// Send it even if the session waits on its person (`--queue`).
    #[serde(default)]
    queue: bool,
    /// The outside agent's message this answers (`--reply-to`, sc-12802).
    #[serde(default, rename = "replyTo")]
    reply_to: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SessionAct {
    to: String,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    answers: Vec<ext::PromptAnswer>,
    #[serde(default)]
    command: Option<String>,
    /// The model to move it to (`fleetlayer session model`), as its harness names it.
    #[serde(default)]
    model: Option<String>,
    /// A close that goes ahead over a draft in the session's input line (`--discard-draft`).
    #[serde(default, rename = "discardDraft")]
    discard_draft: bool,
    #[serde(default)]
    force: bool,
    why: Option<String>,
    caller: Option<Caller>,
}

#[derive(Debug, Deserialize)]
struct SessionOpen {
    #[serde(flatten)]
    spec: l::StartSpec,
    /// Resume the most recent session that had this tab's name (`session resume --tab`, no ID): found anywhere,
    /// refused when it's ambiguous (that name on several nodes, and no `on`).
    #[serde(default, rename = "resumeTab")]
    resume_tab: bool,
    on: Option<String>,
    why: Option<String>,
    caller: Option<Caller>,
    /// Mark it optional for usage once it's running (`session tier`).
    #[serde(default)]
    tier: Option<u8>,
    /// Once its first prompt went in, wait for the reply: `true` for up to five minutes, or a number of seconds (at
    /// most ten minutes). The answer adds `reply` and `replyStatus` (sc-8854).
    #[serde(default)]
    wait: Option<Value>,
}

/// How long `wait` asks for: none for `false` or nothing.
fn wait_for(w: Option<&Value>) -> Option<std::time::Duration> {
    match w? {
        Value::Bool(true) => Some(crate::start::REPLY_WAIT),
        Value::Number(n) => n.as_u64().filter(|n| *n > 0).map(std::time::Duration::from_secs),
        _ => None,
    }
}

/// The most recent session that went by tab `tab` (on `on`, when given), anywhere in the fleet: its ID and node. Never
/// a guess: the same name on several nodes is refused, naming each, and none found says so (sc-8854).
async fn resolve_tab(node: &Node, tab: &str, on: Option<&str>) -> Result<(String, String), RpcError> {
    let peer = node
        .link
        .peer()
        .await
        .ok_or_else(|| RpcError::not_here(format!("{} isn't linked to a control plane now", node.name)))?;
    let v: Value = peer.request(l::method::FIND, &json!({"text": tab})).await?;
    pick_tab(&v, tab, on)
}

/// [`resolve_tab`]'s choice among `find`'s answer.
fn pick_tab(v: &Value, tab: &str, on: Option<&str>) -> Result<(String, String), RpcError> {
    let mut hits: Vec<Value> = v["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["tab"].as_str() == Some(tab) && on.is_none_or(|n| r["node"].as_str() == Some(n)))
        .cloned()
        .collect();
    hits.sort_by(|a, b| b["lastActiveAt"].as_str().cmp(&a["lastActiveAt"].as_str()));
    let Some(newest) = hits.first() else {
        return Err(RpcError::refused(format!(
            "no session has had the tab name {tab:?}{}: `fleetlayer find {tab}` searches more widely",
            on.map(|n| format!(" on {n}")).unwrap_or_default()
        )));
    };
    let nodes: std::collections::BTreeSet<&str> = hits.iter().filter_map(|r| r["node"].as_str()).collect();
    if nodes.len() > 1 {
        let list: Vec<String> = hits
            .iter()
            .take(8)
            .map(|r| {
                format!(
                    "{} on {} (last active {})",
                    r["sessionId"].as_str().unwrap_or("?"),
                    r["node"].as_str().unwrap_or("?"),
                    r["lastActiveAt"].as_str().unwrap_or("?")
                )
            })
            .collect();
        return Err(RpcError::refused(format!(
            "the tab name {tab:?} is on several nodes: say which with --on, or give the session ID. {}",
            list.join("; ")
        )));
    }
    let id = newest["sessionId"].as_str().unwrap_or_default().to_string();
    let at = newest["node"].as_str().unwrap_or_default().to_string();
    Ok((id, at))
}

#[derive(Debug, Deserialize)]
struct SubscribeArgs {
    channel: String,
    subject: Option<String>,
    /// `<tab>@<node>`; the calling session when absent.
    target: Option<String>,
    caller: Option<Caller>,
    /// `{cwd?, harness?}`: the subscription starts its session (`fleetlayer subscribe --start`).
    #[serde(default)]
    start: Option<Value>,
    /// A commit subscription's wait in seconds (`--within`).
    #[serde(default)]
    within: Option<u64>,
    /// Only events of these kinds (`--kind`).
    #[serde(default)]
    kinds: Vec<String>,
    /// CI results only when they failed (`--failures`).
    #[serde(default)]
    failures: bool,
    /// A commit subscription hears each result on its own, not one summary (`--each`).
    #[serde(default)]
    each: bool,
    /// Only events with these GitHub actions (`--actions`).
    #[serde(default)]
    actions: Vec<String>,
    /// Nothing by bots (`--skip-bots`).
    #[serde(default, rename = "skipBots")]
    skip_bots: bool,
    /// A bot's edits of its comments too (`--bot-edits`).
    #[serde(default, rename = "botEdits")]
    bot_edits: bool,
    /// Nothing by these logins (`--skip-author`).
    #[serde(default, rename = "skipAuthors")]
    skip_authors: Vec<String>,
}

impl Local {
    /// `node/inbox` and `node/session_report`, as the session the caller resolves to.
    async fn inbox(&self, method: &str, p: Value) -> Result<Value, RpcError> {
        let c = self.caller(p.get("caller").and_then(|c| serde_json::from_value(c.clone()).ok()).as_ref()).await;
        inbox(&self.node, c, method, p).await
    }

    /// The session the caller says it runs in, if this node knows it.
    async fn caller(&self, c: Option<&Caller>) -> Option<crate::sessions::Session> {
        let c = c?;
        if let Some(id) = &c.session_id
            && let Some(s) = self.node.registry.get(id).await
        {
            return Some(s);
        }
        self.node.registry.by_address(c.address.as_deref()?).await
    }
}

/// `node/inbox` and `node/session_report` for the session `c` the caller resolved to: only ever its own inbox, never
/// one named in the arguments.
/// This node's sessions, marked as the fleet view marks them: paused for usage, from this node's own holds
/// (sc-13288).
async fn sessions_here(node: &Node) -> Result<Value, RpcError> {
    let mut sessions = serde_json::to_value(node.registry.all().await).map_err(RpcError::internal)?;
    for s in sessions.as_array_mut().into_iter().flatten() {
        let Some(id) = s["sessionId"].as_str().map(str::to_string) else { continue };
        if let Some(p) = node.holds.paused(&id).await {
            s["pausedForUsage"] = json!({"until": p.until, "why": p.why});
        }
    }
    answer(&json!({"node": node.name, "sessions": sessions}))
}

async fn inbox(node: &Node, c: Option<crate::sessions::Session>, method: &str, p: Value) -> Result<Value, RpcError> {
    let s = c.ok_or_else(|| {
        RpcError::refused(
            "this node doesn't know the session you're calling from: run it as the session that reads its own inbox \
             (FLEETLAYER_SESSION_ID set to its ID)",
        )
    })?;
    let (peer, _) = crate::act::harness_of(node, &s).await.filter(|(_, r)| r.inbox).ok_or_else(|| {
        RpcError::refused(format!(
            "{} doesn't read its own inbox: messages reach it through its harness or its terminal",
            s.name()
        ))
    })?;
    if method == "node/inbox" {
        let wait = p["wait"].as_u64().unwrap_or(0).min(25);
        let req = ext::InboxRequest { session_id: s.session_id.clone(), after: p["after"].as_u64(), wait };
        let page: ext::InboxPage =
            peer.request_within(ext::method::HARNESS_INBOX, &req, std::time::Duration::from_secs(wait + 15)).await?;
        answer(&page)
    } else {
        let status: ext::Status = params(p["status"].clone())?;
        let note = p["note"].as_str().map(str::to_string);
        let req = ext::InboxReport { session_id: s.session_id.clone(), status, note };
        let _: Value =
            peer.request_within(ext::method::HARNESS_REPORT, &req, std::time::Duration::from_secs(15)).await?;
        Ok(json!({}))
    }
}

/// One local-socket request without a connection: what the node's MCP server (`crate::mcp_server`) calls, with the
/// caller its connection named, so a tool call is answered exactly as the same CLI command is.
pub(crate) async fn call(node: Arc<Node>, method: &str, p: Value) -> Result<Value, RpcError> {
    crate::link::one_request(Local { node }.handle(method, p)).await
}

#[async_trait]
impl Handler for Local {
    async fn request(&self, _peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
        crate::link::one_request(self.handle(method, p)).await
    }
}

impl Local {
    async fn handle(&self, method: &str, p: Value) -> Result<Value, RpcError> {
        let node = &self.node;
        match method {
            "node/status" => {
                let mut plugins = vec![];
                for p in &node.plugins {
                    plugins.push(p.status().await);
                }
                let mut control = node.link.state().await;
                // Which mode the node is in: whether it refuses what its control plane can't prove (`hosted.rs`).
                control["untrusted"] = json!(crate::hosted::untrusted(node));
                answer(&json!({
                    "control": control,
                    "health": crate::heartbeat::health(node, node.has_control).await,
                    "node": node.name,
                    "publicKey": node.public_key,
                    "keyFingerprint": crate::keys::fingerprint(&node.public_key),
                    "machine": node.machine,
                    "user": node.user,
                    "version": env!("CARGO_PKG_VERSION"),
                    "commit": fleetlayer_protocol::build::commit(),
                    "plugins": plugins,
                    "skills": node.skills,
                }))
            }
            // Link to the control plane again now, if not linked (`fleetlayer move` after a control plane came back).
            "node/relink" => answer(&json!({"linked": node.link.relink_now().await})),
            "node/tools_enable" | "node/tools_disable" => {
                let name = p["tool"].as_str().ok_or_else(|| RpcError::invalid_params("tool"))?;
                let tool = node
                    .tools
                    .iter()
                    .find(|t| t.name == name)
                    .ok_or_else(|| RpcError::not_here(format!("{} shares no tool called {name}", node.name)))?;
                if method == "node/tools_disable" {
                    node.opt_ins.disable(name).await;
                    tracing::info!(tool = name, "opt-in ended by hand");
                    crate::me::announce(node).await;
                    return answer(&json!({"tool": name, "enabled": false}));
                }
                let minutes = p["minutes"].as_u64().unwrap_or(120).clamp(1, 24 * 60);
                node.opt_ins.enable(name, std::time::Duration::from_secs(minutes * 60)).await;
                tracing::warn!(tool = name, minutes, networks = ?tool.networks, "opted in: offered on any network");
                crate::me::announce(node).await;
                // Say so again when it lapses.
                let n = node.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(minutes * 60 + 1)).await;
                    crate::me::announce(&n).await;
                });
                answer(&json!({"tool": name, "enabled": true, "minutes": minutes}))
            }
            "node/summaries_import" => {
                node.ask_observer(ext::method::SUMMARY_IMPORT, &p, std::time::Duration::from_secs(600)).await
            }
            "node/find" => {
                let mut v: Value =
                    node.link.ask_again(&node.name, l::method::FIND, &json!({"text": p["text"]})).await?;
                crate::sealed::open_in(node, crate::sealed::Answer::Find, &mut v).await;
                Ok(v)
            }
            "node/summaries" => {
                let mut v: Value = node.link.ask_again(&node.name, l::method::SUMMARIES_SEARCH, &p).await?;
                crate::sealed::open_in(node, crate::sealed::Answer::Summaries, &mut v).await;
                Ok(v)
            }
            "node/fleet" | "node/subscriptions" | "node/subscribe" | "node/unsubscribe" => {
                let (m, p) = match method {
                    // The questions' view, waiting for a change (`fleetlayer ask pending --follow`, sc-10596).
                    "node/fleet" => (
                        l::method::FLEET,
                        json!({"summaries": p.get("summaries"), "forms": p.get("forms"), "unless": p.get("unless"),
                            "wait": p.get("wait")}),
                    ),
                    "node/subscriptions" => (l::method::SUBSCRIPTIONS, json!({})),
                    _ => {
                        let s: SubscribeArgs = params(p)?;
                        let target = match s.target {
                            Some(t) => wire_target(node, not_a_plugin(t)?).await?,
                            None => {
                                let c = self.caller(s.caller.as_ref()).await.ok_or_else(|| {
                                    RpcError::refused("run this from a session, or say which one with --target")
                                })?;
                                // By session ID while names are sealed (sc-9581).
                                format!("{}@{}", crate::sessions::Session::wire_name(node, Some(&c)).await?, node.name)
                            }
                        };
                        let m = if method == "node/subscribe" { l::method::SUBSCRIBE } else { l::method::UNSUBSCRIBE };
                        let start = if method == "node/subscribe" { s.start.filter(|v| !v.is_null()) } else { None };
                        (
                            m,
                            json!({"channel": s.channel, "subject": s.subject, "target": target, "start": start,
                            "within": s.within, "kinds": s.kinds, "failures": s.failures, "actions": s.actions,
                            "skipBots": s.skip_bots, "botEdits": s.bot_edits, "skipAuthors": s.skip_authors, "each": s.each}),
                        )
                    }
                };
                // Each is safe to ask twice: a read, or a subscription kept once per channel, subject and target.
                let mut v: Value = node.link.ask_again(&node.name, m, &p).await?;
                // Nothing pending though results are in: GitHub may have runs the control plane never heard start
                // (sc-11846). Asked once; the subscription is made again with them, so it waits for them too.
                if m == l::method::SUBSCRIBE
                    && let Some(running) = crate::ci_check::missed(&v).await
                {
                    let mut again = p.clone();
                    again["running"] = json!(running);
                    v = node.link.ask_again(&node.name, m, &again).await?;
                }
                if m == l::method::SUBSCRIBE || m == l::method::UNSUBSCRIBE {
                    // The node's own subscription for its pull request check follows its sessions' (`pr_check.rs`).
                    crate::pr_check::changed(self.node.clone());
                }
                if m == l::method::FLEET {
                    // The directory first: it takes its envelopes out, so the summaries' quick check still works.
                    crate::sealed_directory::open_in(node, &mut v).await;
                    crate::sealed::open_in(node, crate::sealed::Answer::Fleet, &mut v).await;
                }
                Ok(v)
            }
            // An answer typed in this session's terminal (Claude Code's Fleetlayer plugin, sc-10596): to the control
            // plane as from this session, which decides it as a message to the asking session.
            "node/form_answer" => {
                let c =
                    self.caller(p.get("caller").and_then(|c| serde_json::from_value(c.clone()).ok()).as_ref()).await;
                let caller = crate::sessions::Session::wire_name(node, c.as_ref()).await?;
                let mut a = p.clone();
                a["caller"] = json!(caller);
                let a: fleetlayer_protocol::forms::TerminalAnswer = params(a)?;
                node.link.ask_again(&node.name, l::method::FORM_ANSWER, &a).await
            }
            // The node owner's Needs you history from this node's sessions (`fleetlayer todo done`, sc-11953).
            "node/todo_done" => {
                let q = json!({"q": p.get("q"), "limit": p.get("limit"), "before": p.get("before")});
                node.link.ask_again(&node.name, l::method::TODO_DONE, &q).await
            }
            "node/parser_test" => crate::parsers::test(&p).await,
            "node/endpoints" | "node/endpoint_config" | "node/endpoint_parser" => {
                let peer = node.link.peer_or_wait(&node.name).await?;
                // As the calling session, or the node's shell when it isn't one.
                let c =
                    self.caller(p.get("caller").and_then(|c| serde_json::from_value(c.clone()).ok()).as_ref()).await;
                let caller = crate::sessions::Session::wire_name(node, c.as_ref()).await?;
                let caller = format!("{caller}@{}", node.name);
                if method == "node/endpoints" {
                    return node.link.ask_again(&node.name, l::method::ENDPOINTS, &json!({"caller": caller})).await;
                }
                if method == "node/endpoint_parser" {
                    return crate::parsers::local(node, &peer, &caller, &p).await;
                }
                let endpoint = p["endpoint"].as_str().ok_or_else(|| RpcError::invalid_params("endpoint"))?;
                let req = l::EndpointConfigRequest {
                    endpoint: endpoint.to_string(),
                    caller,
                    change: p.get("change").filter(|c| !c.is_null()).cloned(),
                };
                peer.request::<_, Value>(l::method::ENDPOINT_CONFIG, &req).await
            }
            // The person's own undo, at this machine. Processes of this user can write the file anyway; this only
            // puts back a copy Fleetlayer kept.
            "node/own_file_restore" => {
                let name = p["name"].as_str().ok_or_else(|| RpcError::invalid_params("name"))?.to_string();
                let from = p["from"].as_str().map(std::path::PathBuf::from);
                let outcome = crate::own_files::restore(node, &name, from.as_deref()).map_err(RpcError::refused)?;
                Ok(json!({"outcome": outcome}))
            }
            "node/instructions_show" | "node/instructions_propose" => {
                let peer = node.link.peer_or_wait(&node.name).await?;
                if method == "node/instructions_show" {
                    return node.link.ask_again(&node.name, l::method::INSTRUCTIONS_SHOW, &json!({})).await;
                }
                // Always as the calling session: it's told what came of its proposal.
                let c = self
                    .caller(p.get("caller").and_then(|c| serde_json::from_value(c.clone()).ok()).as_ref())
                    .await
                    .ok_or_else(|| RpcError::refused("run this from a session: a proposal is a session's"))?;
                let r = l::InstructionsPropose {
                    caller: crate::sessions::Session::wire_name(node, Some(&c)).await?,
                    part: p["part"].as_str().unwrap_or("everyone").to_string(),
                    text: p["text"].as_str().ok_or_else(|| RpcError::invalid_params("text"))?.to_string(),
                    why: p["why"].as_str().unwrap_or("").to_string(),
                    base: p["base"].as_i64(),
                };
                peer.request::<_, Value>(l::method::INSTRUCTIONS_PROPOSE, &r).await
            }
            "node/watch" | "node/unwatch" | "node/watches" => {
                let peer = node.link.peer_or_wait(&node.name).await?;
                match method {
                    "node/watch" => {
                        // Always for the calling session: a watch's note is its own words, never another's.
                        let c = self
                            .caller(p.get("caller").and_then(|c| serde_json::from_value(c.clone()).ok()).as_ref())
                            .await
                            .ok_or_else(|| {
                                RpcError::refused("run this from a session: a watch tells the session that set it")
                            })?;
                        let mut w: l::WatchRequest = serde_json::from_value(p).map_err(RpcError::invalid_params)?;
                        w.target =
                            format!("{}@{}", crate::sessions::Session::wire_name(node, Some(&c)).await?, node.name);
                        // A session on another node, with names sealed: named by sealed address.
                        w.address = None;
                        if w.channel == "session.status"
                            && let Some(subject) = w.subject.take()
                        {
                            let (subject, address) = crate::sealed_names::address_of(node, &subject).await?;
                            (w.subject, w.address) = (Some(subject), address);
                        }
                        peer.request::<_, Value>(l::method::WATCH, &w).await
                    }
                    "node/unwatch" => {
                        node.link.ask_again(&node.name, l::method::UNWATCH, &json!({"id": p["id"]})).await
                    }
                    _ => node.link.ask_again(&node.name, l::method::WATCHES, &json!({})).await,
                }
            }
            "node/events" => {
                let peer = node.link.peer_or_wait(&node.name).await?;
                let target = match p.get("target").and_then(Value::as_str) {
                    Some(t) => wire_target(node, not_a_plugin(t.to_string())?).await?,
                    None => {
                        let c = self
                            .caller(p.get("caller").and_then(|c| serde_json::from_value(c.clone()).ok()).as_ref())
                            .await
                            .ok_or_else(|| {
                                RpcError::refused("run this from a session, or say which one with --target")
                            })?;
                        format!("{}@{}", crate::sessions::Session::wire_name(node, Some(&c)).await?, node.name)
                    }
                };
                let req = l::EventsRequest {
                    target,
                    channel: p.get("channel").and_then(Value::as_str).map(str::to_string),
                    all: p.get("all").and_then(Value::as_bool).unwrap_or(false),
                    peek: p.get("peek").and_then(Value::as_bool).unwrap_or(false),
                    limit: p.get("limit").and_then(Value::as_u64).map(|n| n.min(500) as u32),
                };
                peer.request::<_, Value>(l::method::EVENTS, &req).await
            }
            "node/readings" => crate::readings::latest(node, &p).await,
            // A sealed answer from a plugin elsewhere (a 1Password reveal), opened with this node's key: every process
            // of this Unix user could read the key itself, so this gives nothing new; values never leave this node.
            "node/secrets_open" => {
                let sealed = p["sealed"].as_str().ok_or_else(|| RpcError::invalid_params("sealed"))?;
                // Both layers, or refused: a copy with the X25519 layer alone doesn't open.
                // `source`: the node asked, whose signature a node that doesn't trust its plane needs, and `plugin`
                // the plugin asked there (sc-10787). `untrusted` tells the caller to hold the items to its own
                // freshness check, since the plane could replay an older answer (sc-10854).
                let source = p["source"].as_str();
                let plugin = p["plugin"].as_str().unwrap_or("1password");
                let items = crate::sync::open_reveal(node, sealed, source, plugin)
                    .await
                    .map_err(|e| RpcError::refused(format!("opening it with this node's keys: {e}")))?;
                answer(&json!({"items": items, "untrusted": crate::hosted::untrusted(node)}))
            }
            // Values a run of this Unix user got without delivery (asked each time): redacted from what the node sends
            // for a day. Any process of the user could do worse than add redactions, so this gives nothing new.
            "node/secrets_remember" => {
                let secrets: Vec<fleetlayer_secrets::Secret> = p
                    .get("secrets")
                    .and_then(|s| serde_json::from_value(s.clone()).ok())
                    .ok_or_else(|| RpcError::invalid_params("secrets: [{ref, value}]"))?;
                if secrets.len() > 100 {
                    return Err(RpcError::invalid_params("at most 100 secrets at once"));
                }
                let n = secrets.len();
                node.secrets.remember(secrets);
                answer(&json!({"remembered": n, "forSecs": crate::secrets::ASKED_FOR.as_secs()}))
            }
            "node/identity_status" => answer(&crate::openbao::status(node).await.map_err(RpcError::refused)?),
            "node/identity_enrol" => answer(&crate::openbao::enrol(node).await.map_err(RpcError::refused)?),
            // bao:// references for one run, read with a workload token for this node (`openbao.rs`): values only
            // to this Unix user's processes, over this socket, and kept redacted from what the node sends for a day.
            "node/secrets_resolve" => {
                let refs: Vec<String> = p
                    .get("refs")
                    .and_then(|r| serde_json::from_value(r.clone()).ok())
                    .ok_or_else(|| RpcError::invalid_params("refs: [bao://…]"))?;
                if refs.is_empty() || refs.len() > 50 {
                    return Err(RpcError::invalid_params("one to fifty references"));
                }
                let run = crate::openbao::Run {
                    why: p.get("why").and_then(Value::as_str).map(str::to_string),
                    command: p.get("command").and_then(|c| serde_json::from_value(c.clone()).ok()).unwrap_or_default(),
                    cwd: p.get("cwd").and_then(Value::as_str).unwrap_or_default().to_string(),
                    wait: std::time::Duration::from_secs(
                        p.get("waitSecs").and_then(Value::as_u64).unwrap_or(600).min(3600),
                    ),
                };
                let mut values = crate::openbao::resolve(node, &refs, &run).await.map_err(RpcError::refused)?;
                // Signed into the audit log before the values leave the node, and not handed over without a receipt
                // (sc-9601): the references and the run, never the values.
                let detail = json!({"refs": &refs, "why": &run.why, "command": run.command.first()}).to_string();
                if let Err(why) = crate::audit::record(node, "resolve", "secrets:bao", &detail).await {
                    for v in values.values_mut() {
                        zeroize::Zeroize::zeroize(v);
                    }
                    return Err(RpcError::refused(format!(
                        "{} couldn't record handing these secrets over in the audit log: {why}",
                        node.name
                    )));
                }
                node.secrets.remember(
                    values
                        .iter()
                        .map(|(r, v)| fleetlayer_secrets::Secret { reference: r.clone(), value: v.clone() })
                        .collect(),
                );
                let out = answer(&json!({"values": &values}));
                for v in values.values_mut() {
                    zeroize::Zeroize::zeroize(v);
                }
                out
            }
            "node/secrets_put" => answer(&crate::secret_put::put(node, p).await?),
            "node/secrets_remove" => {
                answer(&crate::secret_put::remove_here(node, p["name"].as_str().unwrap_or_default()).await?)
            }
            "node/secrets_forget" => match crate::sync::forget_all(node).await {
                Ok(n) => answer(&json!({"forgotten": n})),
                Err(e) => Err(RpcError::refused(e.to_string())),
            },
            "node/me" => {
                let c =
                    self.caller(p.get("caller").and_then(|c| serde_json::from_value(c.clone()).ok()).as_ref()).await;
                // Shown here by its own name; the plane is asked about it by the name it knows it by (its session ID
                // while names are sealed).
                let caller = c.as_ref().map(|s| s.name().to_string()).unwrap_or("-".into());
                let mut local = json!({"node": node.name, "caller": caller, "address": format!("{caller}@{}", node.name),
                    "harness": c.as_ref().and_then(|s| s.meta.harness.clone())});
                // Through a control-plane restart it waits for the link (sc-9875): `fleetlayer lease` finds the leases
                // authority here.
                let me = match crate::sessions::Session::wire_name(node, c.as_ref()).await {
                    Ok(caller) => {
                        node.link.ask_again::<_, Value>(&node.name, l::method::ME, &l::MeRequest { caller }).await
                    }
                    Err(e) => Err(e),
                };
                match me {
                    Ok(me) => local["me"] = me,
                    Err(e) if e.code == fleetlayer_protocol::rpc::code::NOT_HERE => local["offline"] = json!(true),
                    Err(e) => return Err(e),
                }
                answer(&local)
            }
            "node/services" => {
                let mut services = vec![];
                for p in &node.plugins {
                    for s in p.services().await {
                        let mut v = serde_json::to_value(&s).map_err(|e| RpcError::internal(e.to_string()))?;
                        v["plugin"] = json!(p.name());
                        v["hosts"] = json!(s.hosts);
                        services.push(v);
                    }
                }
                answer(&json!({"services": services}))
            }
            "node/session_open" => {
                let mut o: SessionOpen = params(p)?;
                if o.resume_tab && o.spec.resume.is_none() {
                    let tab =
                        o.spec.tab.clone().ok_or_else(|| RpcError::invalid_params("give a session ID or --tab"))?;
                    let (id, on) = resolve_tab(node, &tab, o.on.as_deref()).await?;
                    o.spec.resume = Some(id);
                    o.on = Some(on);
                }
                let caller = self.caller(o.caller.as_ref()).await;
                let wait = wait_for(o.wait.as_ref());
                let started =
                    crate::start::open(node, o.spec, o.on.as_deref(), o.why.clone(), caller.as_ref(), o.tier).await?;
                let mut v = serde_json::to_value(&started).map_err(RpcError::internal)?;
                if let (Some(within), Some(id), Some(true)) =
                    (wait, started.session_id.as_deref(), started.prompt_delivered)
                {
                    // The start worked: a reply it can't wait for says why, never undoes it.
                    match crate::sessions::Session::wire_name(node, caller.as_ref()).await {
                        Ok(name) => {
                            let r = crate::start::await_reply(node, id, &started.node, within, name).await;
                            v["reply"] = r["reply"].clone();
                            v["replyStatus"] = r["replyStatus"].clone();
                            if !r["replyError"].is_null() {
                                v["replyError"] = r["replyError"].clone();
                            }
                        }
                        Err(e) => v["replyError"] = json!(e.message),
                    }
                }
                // Its tier, once it's running: kept by the control plane. A start on another node carried it, bound
                // to its approval, and the control plane set it (sc-9655); one here is set now, checked as the
                // caller's `close` on it. A start that worked isn't undone by a tier that couldn't be set; the answer
                // says so.
                let set_already = started.tier.is_some() || started.tier_error.is_some();
                if let Some(tier) = o.tier.filter(|_| !set_already) {
                    let named = crate::sessions::Session::wire_name(node, caller.as_ref()).await;
                    let name = named.clone().unwrap_or_default();
                    let to = format!(
                        "{}@{}",
                        v["sessionId"].as_str().or(v["tab"].as_str()).unwrap_or_default(),
                        v["node"].as_str().unwrap_or(&node.name)
                    );
                    let caller_session_id = caller.as_ref().map(|s| s.session_id.clone());
                    let addressed = match &named {
                        Err(e) => Err(e.clone()),
                        Ok(_) => crate::sealed_names::address_of(node, &to).await,
                    };
                    let set = match (node.link.peer().await, addressed) {
                        (_, Err(e)) => Err(e),
                        (Some(peer), Ok((to, address))) => {
                            let req = l::SessionTier {
                                to,
                                tier: Some(tier),
                                unpause: false,
                                caller: name,
                                caller_session_id,
                                justification: o.why,
                                address,
                            };
                            peer.request::<_, Value>(l::method::SESSION_TIER, &req).await
                        }
                        (None, _) => Err(RpcError::not_here("this node isn't linked to a control plane now")),
                    };
                    match set {
                        Ok(t) => v["tier"] = t["tier"].clone(),
                        Err(e) => v["tierError"] = serde_json::json!(e.message),
                    }
                }
                Ok(v)
            }
            "node/session_switch" => {
                let c =
                    self.caller(p.get("caller").and_then(|c| serde_json::from_value(c.clone()).ok()).as_ref()).await;
                let ask: crate::switch::Ask = serde_json::from_value(p.clone()).map_err(RpcError::invalid_params)?;
                crate::switch::start(node, ask, c.as_ref()).await
            }
            "node/session_restart" => {
                let c =
                    self.caller(p.get("caller").and_then(|c| serde_json::from_value(c.clone()).ok()).as_ref()).await;
                let ask: crate::restart::Ask = serde_json::from_value(p.clone()).map_err(RpcError::invalid_params)?;
                crate::restart::start(node, ask, c.as_ref()).await
            }
            "node/session_handoff" => {
                let c =
                    self.caller(p.get("caller").and_then(|c| serde_json::from_value(c.clone()).ok()).as_ref()).await;
                let ask: crate::handoffs::Ask = serde_json::from_value(p.clone()).map_err(RpcError::invalid_params)?;
                answer(&crate::handoffs::start(node, ask, c.as_ref()).await?)
            }
            "node/handoff_get" => {
                let c =
                    self.caller(p.get("caller").and_then(|c| serde_json::from_value(c.clone()).ok()).as_ref()).await;
                let id = p["id"].as_str().ok_or_else(|| RpcError::invalid_params("say which handoff"))?;
                let why = p["why"].as_str().map(str::to_string);
                answer(&crate::handoffs::get(node, id, c.as_ref(), why).await?)
            }
            "node/transcript_search" => {
                let c =
                    self.caller(p.get("caller").and_then(|c| serde_json::from_value(c.clone()).ok()).as_ref()).await;
                let caller = crate::sessions::Session::wire_name(node, c.as_ref()).await?;
                let query: l::TranscriptQuery = serde_json::from_value(p.clone()).map_err(RpcError::invalid_params)?;
                if p["all"].as_bool() == Some(true) {
                    return answer(&crate::transcripts::search_all(node, query, caller).await?);
                }
                let on = p["on"].as_str().filter(|n| *n != node.name);
                let mut v = serde_json::to_value(crate::transcripts::search(node, on, query, caller).await?)
                    .map_err(RpcError::internal)?;
                // Another node's `searched` counts only the transcripts behind the hits the caller may read.
                if on.is_some() {
                    v["readableOnly"] = json!(true);
                }
                answer(&v)
            }
            "node/transcript_read" => {
                let c =
                    self.caller(p.get("caller").and_then(|c| serde_json::from_value(c.clone()).ok()).as_ref()).await;
                let caller = crate::sessions::Session::wire_name(node, c.as_ref()).await?;
                let caller_id = c.as_ref().map(|s| s.session_id.clone());
                let to = p["to"].as_str().ok_or_else(|| RpcError::invalid_params("say which session"))?.to_string();
                let why = p["why"].as_str().map(str::to_string);
                let range: l::TranscriptRange = serde_json::from_value(p.clone()).map_err(RpcError::invalid_params)?;
                answer(&crate::transcripts::read(node, &to, range, caller, caller_id, why).await?)
            }
            "node/session_close"
            | "node/session_answer"
            | "node/session_command"
            | "node/session_model"
            | "node/session_interrupt"
            | "node/session_send_now" => {
                let a: SessionAct = params(p)?;
                let caller = self.caller(a.caller.as_ref()).await;
                let name = crate::sessions::Session::caller_on(node, caller.as_ref()).await?;
                let caller_id = caller.as_ref().filter(|_| name != "-").map(|c| c.session_id.clone());
                let action = match method {
                    "node/session_close" => l::SessionAction::Close { discard_draft: a.discard_draft, force: a.force },
                    "node/session_interrupt" => l::SessionAction::Interrupt,
                    "node/session_send_now" => l::SessionAction::SendNow,
                    "node/session_command" => l::SessionAction::Command {
                        command: a.command.ok_or_else(|| RpcError::invalid_params("say which command"))?,
                    },
                    "node/session_model" => l::SessionAction::SetModel {
                        model: a.model.ok_or_else(|| RpcError::invalid_params("say which model"))?,
                    },
                    _ => {
                        let prompt =
                            a.prompt.ok_or_else(|| RpcError::invalid_params("say which prompt with --prompt"))?;
                        l::SessionAction::Answer { prompt, answers: a.answers }
                    }
                };
                answer(&crate::act::act(node, &a.to, action, a.why, name, caller_id).await?)
            }
            // Acknowledge what the key log check saw (`fleetlayer node key-log ack`): kept, as acknowledged.
            "node/key_log_ack" => {
                let reset = p["reset"].as_bool().unwrap_or(false);
                let n = crate::key_log::ack(node, reset).await.map_err(RpcError::internal)?;
                answer(&json!({"acknowledged": n}))
            }
            // Drain a node, or undrain it (`fleetlayer node drain`): decided and kept by the control plane.
            "node/drain" => {
                let caller: Option<Caller> = serde_json::from_value(p["caller"].clone()).ok();
                let ask: crate::drain::Ask = params(p)?;
                let caller = self.caller(caller.as_ref()).await;
                let name = crate::sessions::Session::caller_on(node, caller.as_ref()).await?;
                // Its messages come from the session that drains, or the shell, as any message from here would.
                let from = match &caller {
                    Some(c) => From {
                        label: format!("{} ({})", c.name(), node.name),
                        name: c.tab().map(|_| c.name().to_string()),
                        node: Some(node.name.clone()),
                        session_id: Some(c.session_id.clone()),
                    },
                    None => From { label: format!("a shell on {}", node.name), ..Default::default() },
                };
                crate::drain::run(node, &name, from, ask).await
            }
            // Put a session under a project (`fleetlayer session project`): this node's sessions only, kept here.
            "node/session_project" => {
                let to = p["to"].as_str().ok_or_else(|| RpcError::invalid_params("say which session"))?;
                let to = match to.rsplit_once('@') {
                    Some((name, on)) if on == node.name => name,
                    Some((_, on)) if !to.starts_with('@') => {
                        return Err(RpcError::refused(format!(
                            "{to} is on {on}: choose its project there (a session's project is its node's to keep)"
                        )));
                    }
                    _ => to,
                };
                let project = p["project"].as_str().map(str::trim).filter(|x| !x.is_empty());
                let projects = node.registry.projects();
                if !projects.enabled() {
                    return Err(RpcError::refused(format!(
                        "{} groups no sessions: list its projects under projects: in node.yaml first",
                        node.name
                    )));
                }
                let found = node.registry.find(to).await;
                let s = match found.as_slice() {
                    [s] => s.clone(),
                    [] => return Err(RpcError::no_such(&format!("session {to} on {}", node.name), vec![])),
                    _ => {
                        return Err(RpcError::refused(format!("{to} names more than one session: use its session ID")));
                    }
                };
                node.registry.choose_project(&s.session_id, project).await.map_err(RpcError::internal)?;
                let now = node.registry.get(&s.session_id).await.and_then(|s| s.meta.project);
                answer(&json!({"sessionId": s.session_id, "project": now, "projects": projects.names()}))
            }
            "node/session_tier" | "node/session_overflow" => {
                let c =
                    self.caller(p.get("caller").and_then(|c| serde_json::from_value(c.clone()).ok()).as_ref()).await;
                let caller = crate::sessions::Session::wire_name(node, c.as_ref()).await?;
                let peer = node.link.peer_or_wait(&node.name).await?;
                let to = p["to"].as_str().ok_or_else(|| RpcError::invalid_params("to"))?;
                let (to, address) = crate::sealed_names::address_of(node, to).await?;
                if method == "node/session_overflow" {
                    let on = p["on"].as_bool().ok_or_else(|| RpcError::invalid_params("on: true or false"))?;
                    let req = l::SessionOverflow {
                        to,
                        on,
                        caller,
                        caller_session_id: c.as_ref().map(|s| s.session_id.clone()),
                        justification: p["why"].as_str().map(str::to_string),
                        address,
                    };
                    return peer.request::<_, Value>(l::method::SESSION_OVERFLOW, &req).await;
                }
                let req = l::SessionTier {
                    to,
                    tier: p["tier"].as_u64().map(|t| t.min(255) as u8),
                    unpause: p["unpause"].as_bool().unwrap_or(false),
                    caller,
                    caller_session_id: c.as_ref().map(|s| s.session_id.clone()),
                    justification: p["why"].as_str().map(str::to_string),
                    address,
                };
                peer.request::<_, Value>(l::method::SESSION_TIER, &req).await
            }
            // Boxed, so this rarely used call doesn't make every request's future bigger.
            "node/overflow_cap" => {
                Box::pin(async {
                    let c = self
                        .caller(p.get("caller").and_then(|c| serde_json::from_value(c.clone()).ok()).as_ref())
                        .await;
                    let caller = crate::sessions::Session::wire_name(node, c.as_ref()).await?;
                    let peer = node.link.peer_or_wait(&node.name).await?;
                    let req = l::OverflowCap {
                        amount: p["amount"].as_f64(),
                        off: p["off"].as_bool().unwrap_or(false),
                        caller,
                        caller_session_id: c.as_ref().map(|s| s.session_id.clone()),
                        justification: p["why"].as_str().map(str::to_string),
                    };
                    peer.request::<_, Value>(l::method::OVERFLOW_CAP, &req).await
                })
                .await
            }
            "node/notify" | "node/icon" => {
                let c =
                    self.caller(p.get("caller").and_then(|c| serde_json::from_value(c.clone()).ok()).as_ref()).await;
                let caller = crate::sessions::Session::wire_name(node, c.as_ref()).await?;
                let caller_session_id = c.as_ref().map(|s| s.session_id.clone());
                let peer = node.link.peer_or_wait(&node.name).await?;
                let why = p["why"].as_str().map(str::to_string);
                if method == "node/icon" {
                    let req = l::Icon {
                        caller,
                        caller_session_id,
                        scope: p["scope"].as_str().map(str::to_string),
                        icon: p.get("icon").filter(|i| !i.is_null()).cloned(),
                        clear: p["clear"].as_bool().unwrap_or(false),
                        justification: why,
                    };
                    return peer.request::<_, Value>(l::method::ICON, &req).await;
                }
                let names = |k: &str| {
                    p[k].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                };
                let (session, address) = match p["session"].as_str() {
                    Some(s) => {
                        let (s, a) = crate::sealed_names::address_of(node, s).await?;
                        (Some(s), a)
                    }
                    None => (None, None),
                };
                let req = l::NotifySettings {
                    caller,
                    caller_session_id,
                    person: p["person"].as_str().map(str::to_string),
                    session,
                    address,
                    events: names("events"),
                    devices: names("devices"),
                    muted: p["muted"].as_bool(),
                    reset: p["reset"].as_bool().unwrap_or(false),
                    justification: why,
                };
                peer.request::<_, Value>(l::method::NOTIFY, &req).await
            }
            "node/role_activate" | "node/role_deactivate" | "node/role_list" => {
                let c =
                    self.caller(p.get("caller").and_then(|c| serde_json::from_value(c.clone()).ok()).as_ref()).await;
                let caller = crate::sessions::Session::wire_name(node, c.as_ref()).await?;
                let peer = node.link.peer_or_wait(&node.name).await?;
                let role = || p["role"].as_str().map(str::to_string).ok_or_else(|| RpcError::invalid_params("role"));
                match method {
                    "node/role_activate" => {
                        let req = l::RoleActivate {
                            role: role()?,
                            hold: p["for"].as_str().unwrap_or("1h").to_string(),
                            caller,
                            justification: p["why"].as_str().map(str::to_string),
                        };
                        peer.request::<_, Value>(l::method::ROLE_ACTIVATE, &req).await
                    }
                    "node/role_deactivate" => {
                        let req = l::RoleDeactivate { role: role()?, caller };
                        peer.request::<_, Value>(l::method::ROLE_DEACTIVATE, &req).await
                    }
                    _ => peer.request::<_, Value>(l::method::ROLE_WINDOWS, &l::RoleWindowsRequest { caller }).await,
                }
            }
            "node/host_ask" => {
                // Always in this node's own name: the control plane files requests only for the node that asks.
                let to = p["to"].as_str().unwrap_or_default().to_string();
                if !to.starts_with("host:") {
                    return Err(RpcError::invalid_params("to: host:<name>[:<port>]"));
                }
                let req = l::AccessCheck {
                    tenant: String::new(),
                    who: format!("-@{}", node.name),
                    can: "connect".into(),
                    to,
                    why: p["why"].as_str().map(str::to_string),
                    peek: false,
                };
                let peer = node.link.peer_or_wait(&node.name).await?;
                peer.request_within::<_, Value>(l::method::ACCESS_CHECK, &req, std::time::Duration::from_secs(15)).await
            }
            "node/share" => {
                let c =
                    self.caller(p.get("caller").and_then(|c| serde_json::from_value(c.clone()).ok()).as_ref()).await;
                let caller = crate::sessions::Session::caller_on(node, c.as_ref()).await?;
                crate::pages::share(node, p, caller).await
            }
            // An interviewer's answer or note (sc-9183): only from a session this node runs, on an interviewer node,
            // named to the control plane by its session ID, which checks it's that guest's interviewer.
            "node/interview_reply" | "node/interview_note" => {
                if node.role.is_none() {
                    return Err(RpcError::refused("only a guest door's interviewer node has interviews"));
                }
                let c =
                    self.caller(p.get("caller").and_then(|c| serde_json::from_value(c.clone()).ok()).as_ref()).await;
                let s = c.ok_or_else(|| RpcError::refused("only an interview's own session can do that"))?;
                let text = p["text"].as_str().ok_or_else(|| RpcError::invalid_params("text is required"))?;
                let say = l::InterviewSay {
                    session_id: s.session_id.clone(),
                    text: text.to_string(),
                    to: p["to"].as_str().map(str::to_string),
                };
                let m = if method == "node/interview_reply" {
                    l::method::INTERVIEW_REPLY
                } else {
                    l::method::INTERVIEW_NOTE
                };
                let peer = node.link.peer_or_wait(&node.name).await?;
                peer.request_within(m, &say, std::time::Duration::from_secs(30)).await
            }
            "node/pages_chat" => {
                let c =
                    self.caller(p.get("caller").and_then(|c| serde_json::from_value(c.clone()).ok()).as_ref()).await;
                let caller = crate::sessions::Session::caller_on(node, c.as_ref()).await?;
                let page = p["page"].as_str().ok_or_else(|| RpcError::invalid_params("say which page"))?;
                let text = p["text"].as_str().map(str::to_string);
                let why = p["why"].as_str().map(str::to_string);
                let done = match p.get("done").filter(|d| !d.is_null()) {
                    Some(d) => Some(
                        serde_json::from_value::<l::PagesDone>(d.clone())
                            .map_err(|e| RpcError::invalid_params(format!("done: {e}")))?,
                    ),
                    None => None,
                };
                crate::pages::chat(node, page, text, done, why, caller).await
            }
            "node/pages_email" => {
                let c =
                    self.caller(p.get("caller").and_then(|c| serde_json::from_value(c.clone()).ok()).as_ref()).await;
                let caller = crate::sessions::Session::caller_on(node, c.as_ref()).await?;
                let page = p["page"].as_str().ok_or_else(|| RpcError::invalid_params("say which page"))?;
                crate::pages::email(node, page, &p, caller).await
            }
            // An agent that reads its own messages (`fleetlayer inbox`): only ever its own inbox, the session the caller
            // resolves to, never one named in the arguments.
            // Boxed whole: kept out of this match's future, which is already large (see `one_request`).
            "node/inbox" | "node/session_report" => Box::pin(self.inbox(method, p)).await,
            // Boxed: an await loop here would grow this match's future past the stack (sc-13288).
            "node/sessions" => Box::pin(sessions_here(node)).await,
            ext::method::MESSAGE_SEND => {
                let s: Send = params(p)?;
                let caller = self.caller(s.caller.as_ref()).await;
                let from = match &caller {
                    Some(c) => From {
                        label: format!("{} ({})", c.name(), node.name),
                        name: c.tab().map(|_| c.name().to_string()),
                        node: Some(node.name.clone()),
                        session_id: Some(c.session_id.clone()),
                    },
                    None => {
                        let label = match s.from.as_deref().map(str::trim).filter(|l| !l.is_empty()) {
                            Some(l) => format!("{} ({})", l.chars().take(60).collect::<String>(), node.name),
                            None => format!("a shell on {}", node.name),
                        };
                        From { label, ..Default::default() }
                    }
                };
                let marks = crate::deliver::Marks {
                    untrusted: s.untrusted,
                    subkind: s.subkind.clone(),
                    queue: s.queue,
                    repeat_key: None,
                    reply_to: s.reply_to.clone(),
                };
                answer(&crate::deliver::send(node, &s.to, &s.text, from, s.why.clone(), marks).await?)
            }
            _ => Err(RpcError::method_not_found(method)),
        }
    }
}

/// A `--target` that isn't a plugin: a plugin subscribes and reads what it missed itself, through its own connection
/// (`_fleetlayer.dev/event/*`), never through a session's command.
/// A target a person names (`--target`): one on this node, while names are sealed, goes by its session ID (sc-9581).
/// One on another node is refused here: the control plane lets a node subscribe and read events only for its own
/// sessions, and asking would show it the name.
async fn wire_target(node: &Node, target: String) -> Result<String, RpcError> {
    let (name, at) = crate::deliver::parse_address(&target);
    if let Some(n) = at.filter(|n| *n != node.name) {
        return Err(RpcError::refused(format!(
            "{n} isn't this node: subscribe for its sessions, or read their events, on {n} itself"
        )));
    }
    if !crate::sealed_names::on_for_request(node) {
        return Ok(target);
    }
    let s = crate::deliver::resolve(node, name).await?;
    Ok(format!("{}@{}", crate::sessions::Session::wire_name(node, Some(&s)).await?, node.name))
}

fn not_a_plugin(target: String) -> Result<String, RpcError> {
    if target.starts_with("plugin:") {
        return Err(RpcError::refused(format!(
            "{target} is a plugin: a plugin subscribes to channels and reads the events it missed itself"
        )));
    }
    Ok(target)
}

#[cfg(test)]
mod resolve_tab_tests {
    use super::*;

    #[test]
    fn wait_is_true_or_a_number_of_seconds() {
        use std::time::Duration;
        assert_eq!(wait_for(Some(&json!(true))), Some(crate::start::REPLY_WAIT));
        assert_eq!(wait_for(Some(&json!(90))), Some(Duration::from_secs(90)));
        assert_eq!(wait_for(Some(&json!(false))), None);
        assert_eq!(wait_for(Some(&json!(0))), None);
        assert_eq!(wait_for(None), None);
    }

    #[test]
    fn a_tabs_most_recent_session_is_chosen_and_an_ambiguous_name_refused() {
        let v = json!({"sessions": [
            {"sessionId": "old", "node": "agents", "tab": "ds open source", "lastActiveAt": "2026-11-30T10:00:00Z"},
            {"sessionId": "new", "node": "agents", "tab": "ds open source", "lastActiveAt": "2026-12-01T10:00:00Z"},
            {"sessionId": "mac", "node": "laptop", "tab": "ds infra", "lastActiveAt": "2026-12-01T10:00:00Z"},
            {"sessionId": "srv", "node": "server", "tab": "ds infra", "lastActiveAt": "2026-12-02T10:00:00Z"},
            {"sessionId": "near", "node": "agents", "tab": "ds open source 2", "lastActiveAt": "2026-12-02T10:00:00Z"},
        ]});
        assert_eq!(
            pick_tab(&v, "ds open source", None).unwrap(),
            ("new".into(), "agents".into()),
            "exact name, newest"
        );
        let e = pick_tab(&v, "ds infra", None).unwrap_err();
        assert!(
            e.message.contains("several nodes") && e.message.contains("mac") && e.message.contains("srv"),
            "{}",
            e.message
        );
        assert_eq!(pick_tab(&v, "ds infra", Some("laptop")).unwrap(), ("mac".into(), "laptop".into()));
        assert!(pick_tab(&v, "nothing", None).unwrap_err().message.contains("no session has had"));
    }
}
