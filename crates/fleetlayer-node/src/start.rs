//! Starting and resuming sessions, here or on another node (`fleetlayer session start|resume`, `docs/protocol.md`,
//! "Starting sessions"). The session manager plugin opens a tab without taking focus from anyone; the harness plugin
//! gets the folder ready first (Claude Code: marks it trusted, or the session would wait at the trust prompt). The
//! agent's arguments come from this node's own config (`harnesses:`) and Fleetlayer's few (`--name`, `--resume`),
//! never from the caller. The answer comes once the agent takes input and the session is listed, so a message sent
//! right after reaches it.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use fleetlayer_protocol::ext::{self, From, Located, OpenSession, OpenedSession};
use fleetlayer_protocol::link::{self as l, SessionServe, SessionStart, SessionStarted, StartSpec};
use fleetlayer_protocol::rpc::{RpcError, code};
use serde_json::{Value, json};

use crate::Node;
use crate::sessions::Session;

/// How long a start may take on the node that runs it: herdr waits up to two minutes for the agent to take input,
/// then the session has to be listed.
pub const SERVE_TIMEOUT: Duration = Duration::from_secs(150);
/// A start on another node, through the control plane: a little more than the serving node's own limit.
pub const REMOTE_TIMEOUT: Duration = Duration::from_secs(170);
/// How long to wait for a started session to show up in the node's list.
const LISTED_WITHIN: Duration = Duration::from_secs(15);
/// How long a typed first prompt has to start the session's turn before the start presses Enter once for it (a
/// heavily loaded machine can take the text and lose the key that submits it).
const SUBMITTED_WITHIN: Duration = Duration::from_secs(20);
/// How long a say to a session the node just started waits for its first prompt's turn to begin: the session reads
/// as idle while that prompt is still in its input box, and a say then would find it there.
pub const FIRST_TURN_WAIT: Duration = Duration::from_secs(30);

/// `node/session_open` from the CLI: start or resume here, or on `on` through the control plane.
pub async fn open(
    node: &Arc<Node>,
    mut spec: StartSpec,
    on: Option<&str>,
    why: Option<String>,
    caller: Option<&Session>,
    tier: Option<u8>,
) -> Result<SessionStarted, RpcError> {
    let target = match on {
        Some(n) if n != node.name => Some(n.to_string()),
        Some(_) => None,
        // A resume by ID alone: here if this node knows the session, else wherever the fleet lists it.
        None => match &spec.resume {
            Some(id) if !knows(node, id).await => find_node(node, id).await?,
            _ => None,
        },
    };
    // A prompt from a session, or from another node, is a message from the caller: the agent sees who it's from and
    // where to answer. A person's own shell on this node types it as it is.
    if (caller.is_some() || target.is_some())
        && let Some(text) = spec.prompt.take()
    {
        // Onto another node, the prompt passes through the plane: with names sealed, its caller's line names it by its
        // session ID (sc-9581).
        let from = if target.is_some() { wire_sender(node, caller).await? } else { sender(node, caller) };
        spec.prompt = Some(crate::deliver::render_message(&from, &text));
    }
    let Some(target) = target else {
        let (notify, prompted, via) =
            (spec.notify, spec.prompt.is_some(), if spec.resume.is_some() { "resume" } else { "start" });
        let from = caller.map(|c| format!("{}@{}", c.name(), node.name));
        let wire_caller = Session::caller_on(node, caller).await?;
        // A restart's own resume takes back the room its close freed, and keeps the session that started it: nothing
        // new to record (`restart.rs`).
        let restart = spec.resume.as_deref().is_some_and(crate::restart::resuming);
        if !restart {
            room_here(node, &wire_caller).await?;
        }
        let started = here(node, spec, from.as_deref(), false).await?;
        if restart {
            return Ok(started);
        }
        // Who started it, for the control plane to record (starts through it are recorded there). A request of its
        // own, named now and sent only if nothing became sealed since (sc-10036, sc-10145).
        crate::link::one_request(async {
            let generation = node.link.sealed_generation();
            let Ok(wire_caller) = Session::caller_on(node, caller).await else { return };
            // While names are sealed the child goes by its session ID, never its tab (sc-9581); one whose ID isn't known
            // yet can't be found later by its tab either (reports carry none), so it goes as `-`.
            let tab = if crate::sealed_names::on(node) {
                started.session_id.clone().filter(|id| crate::sealed_names::wire_id(id).is_some()).unwrap_or("-".into())
            } else {
                crate::link::named_clear(generation);
                started.tab.clone()
            };
            let Some(peer) = node.link.peer().await else { return };
            let p = l::SessionParent {
                tab,
                session_id: started.session_id.clone(),
                caller_session_id: caller.filter(|_| wire_caller != "-").map(|c| c.session_id.clone()),
                caller: wire_caller,
                via: via.into(),
                notify,
                prompted,
            };
            peer.notify(l::method::SESSION_PARENT, &p);
        })
        .await;
        return Ok(started);
    };
    // Through a control-plane restart it waits for the link (sc-9875).
    let peer = node.link.peer_or_wait(&node.name).await?;
    let mut req = SessionStart {
        node: target.clone(),
        spec,
        caller: Session::caller_on(node, caller).await?,
        caller_session_id: caller.map(|c| c.session_id.clone()),
        justification: why,
        // Bound to the start's approval and set by the control plane (sc-9655).
        tier,
        address: None,
        prompt_sealed: false,
    };
    // With names sealed, the new tab goes sealed to the node that starts it, and comes back sealed to this one.
    let sealed = crate::sealed_names::seal_start(node, &mut req).await?;
    let mut started: SessionStarted = peer.request_within(l::method::SESSION_START, &req, REMOTE_TIMEOUT).await?;
    crate::sealed_names::open_started(node, &target, sealed.as_deref(), &mut started).await;
    Ok(started)
}

/// Before a start or resume on this node itself: refused when its `capacity:` limits say it's full. The control plane
/// decides (it has the machine's capacity reading and the fleet's other nodes, to name those with room); without a
/// link, only the session cap is checked, here. A plane the node doesn't trust (`control.untrusted`) can refuse but
/// never wave a start past the node's own cap.
async fn room_here(node: &Arc<Node>, caller: &str) -> Result<(), RpcError> {
    // Asked even with no limits here: the control plane also knows whether the node is drained.
    if let Some(peer) = node.link.peer().await {
        match peer.request_within::<_, Value>(l::method::ROOM_CHECK, &json!({"caller": caller}), secs(10)).await {
            Ok(_) if crate::hosted::untrusted(node) => {}
            Ok(_) => return Ok(()),
            Err(e) if e.code == code::REFUSED => return Err(e),
            // A control plane that didn't answer: the cap is still checked here.
            Err(e) if node.capacity.is_empty() => {
                tracing::debug!("checking this node's room with the control plane: {}", e.message);
                return Ok(());
            }
            Err(e) => tracing::info!("checking this node's room with the control plane: {}", e.message),
        }
    }
    room_local(node).await
}

/// The node's own session cap (`capacity:`), checked here: refused when it's full.
async fn room_local(node: &Node) -> Result<(), RpcError> {
    if node.capacity.is_empty() {
        return Ok(());
    }
    // Starts still opening count too, so two at once can't both take the last place.
    let starting = STARTING.lock().expect("starting").len();
    let sessions = node.registry.all().await.iter().filter(|s| s.ended.is_none()).count() + starting;
    match fleetlayer_protocol::room::full(&node.capacity, sessions, None) {
        Some(why) => Err(RpcError::refused(fleetlayer_protocol::room::refusal(&node.name, &why, None))),
        None => Ok(()),
    }
}

/// The turn a start's first prompt begins: `detail: "start"`, from the session or person that started it.
pub fn start_turn(from: Option<&str>, at: jiff::Timestamp) -> ext::Turn {
    use ext::{Turn, TurnCause};
    match from {
        Some(f) if !f.starts_with("person:") => {
            Turn { cause: TurnCause::Message, at, from: Some(f.into()), detail: Some("start".into()) }
        }
        f => Turn {
            cause: TurnCause::Person,
            at,
            from: f.and_then(|f| f.strip_prefix("person:")).map(str::to_string),
            detail: Some("start".into()),
        },
    }
}

/// Who a prompt from this node is from, and where its answer goes.
pub fn sender(node: &Node, caller: Option<&Session>) -> From {
    match caller {
        Some(c) => {
            let name = c.name();
            From {
                label: format!("{name} ({})", node.name),
                name: c.tab().map(|_| c.name().to_string()),
                node: Some(node.name.clone()),
                session_id: Some(c.session_id.clone()),
            }
        }
        None => From { label: format!("a shell on {}", node.name), ..Default::default() },
    }
}

/// [`sender`] for words that pass through the control plane: while names are sealed, a session is named by its
/// session ID there (sc-9581, step 2b-ii C2).
pub async fn wire_sender(node: &Node, caller: Option<&Session>) -> Result<From, RpcError> {
    let mut from = sender(node, caller);
    if let Some(c) = caller {
        let id = Session::wire_name(node, Some(c)).await?;
        if id != c.name() {
            from.label = crate::sealed_names::wire_label(&id, &node.name);
            from.name = from.name.map(|_| id);
        }
    }
    Ok(from)
}

/// Control plane → node: a start for a caller on another node, already allowed there.
pub async fn serve(node: &Arc<Node>, mut req: SessionServe) -> Result<Value, RpcError> {
    // A start by sealed tab: the tab is opened here, and every word that goes back to the plane leaves it out.
    let sealed = match req.address.take() {
        Some(raw) => {
            if req.spec.tab.is_some() {
                return Err(RpcError::invalid_params("a start names its tab once: in the clear or sealed"));
            }
            let caller_node = req.caller.rsplit_once('@').map(|(_, n)| n.to_string()).unwrap_or_default();
            let (tab, id, prompt) = crate::sealed_names::open_start(node, &raw, &caller_node).await?;
            req.spec.prompt =
                crate::sealed_names::start_prompt(prompt, req.spec.prompt.take(), req.untrusted, req.team)?;
            req.spec.tab = Some(tab.clone());
            Some((caller_node, id, tab))
        }
        None => None,
    };
    tracing::info!(caller = %req.caller, tab = ?req.spec.tab, resume = ?req.spec.resume, "session start asked");
    if let (Some(s), Some(prompt)) = (req.spec.speaker.take(), &req.spec.prompt) {
        crate::named_says::record(node, &s, prompt).await;
    }
    // The node's own `capacity:` holds for starts through the plane too, as the plane checks on its side. A restart's
    // own resume takes back the room its close freed (a model move, a switch), and a resume of a session that's running
    // adds none: `here` says it's running.
    let adds = match req.spec.resume.as_deref() {
        Some(id) => !crate::restart::resuming(id) && !node.registry.get(id).await.is_some_and(|s| s.running()),
        None => true,
    };
    if adds {
        room_local(node).await?;
    }
    let from = Some(req.caller.as_str()).filter(|c| *c != "-");
    let started = tokio::time::timeout(SERVE_TIMEOUT, here(node, req.spec, from, true))
        .await
        // Not a refusal: its tab may be open already, so the start still counts against the caller's limits.
        .map_err(|_| RpcError::internal("the session didn't start within two and a half minutes"))?;
    let mut started = match (started, &sealed) {
        (Err(mut e), Some((_, _, tab))) => {
            // its data kept: whether the session may have started (sc-9944); never the sealed name
            if let Some(d) = e.data.as_mut().and_then(Value::as_object_mut) {
                d.remove("tab");
            }
            return Err(RpcError { message: crate::sealed_names::without_tab(&e.message, tab), ..e });
        }
        (Err(mut e), None) if crate::sealed_names::on_for_request(node) => {
            if let Some(d) = e.data.as_mut().and_then(Value::as_object_mut) {
                d.remove("tab");
            }
            return Err(e);
        }
        (r, _) => r?,
    };
    tracing::info!(caller = %req.caller, tab = %started.tab, address = %started.address, "session started");
    let session = match started.session_id.as_deref() {
        Some(id) => format!("session:{id}@{}", node.name),
        None => format!("session:{}", started.address),
    };
    // The audit log is the control plane's: a sealed tab stays out of it.
    let tab = if sealed.is_some() || crate::sealed_names::on(node) { "(sealed)" } else { started.tab.as_str() };
    node.audit.note("start", &session, &format!("caller {}; tab {tab}", req.caller));
    if let Some((caller_node, id, _)) = &sealed {
        crate::sealed_names::seal_started(node, caller_node, id, &mut started).await;
    }
    serde_json::to_value(started).map_err(|e| RpcError::internal(e.to_string()))
}

/// Whether this node can resume `id` itself.
async fn knows(node: &Node, id: &str) -> bool {
    node.registry.get(id).await.is_some() || locate(node, id).await.is_ok()
}

/// The node the fleet lists session `id` on.
async fn find_node(node: &Node, id: &str) -> Result<Option<String>, RpcError> {
    let unknown = || {
        RpcError::new(
            code::UNKNOWN_SESSION,
            format!("{} doesn't know session {id}, and no other node lists it: say where with --on", node.name),
        )
    };
    let Some(peer) = node.link.peer().await else { return Err(unknown()) };
    let fleet: Value = peer.request(l::method::FLEET, &json!({})).await?;
    let found = fleet["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|s| s["sessionId"].as_str() == Some(id))
        .and_then(|s| s["node"].as_str())
        .map(str::to_string);
    if found.is_some() {
        return Ok(found);
    }
    // Closed, so no node lists it: the control plane's index of every session, ended ones too, says where it ran
    // (a Codex thread closed a minute ago, before it had a summary: sc-12674).
    let found: Value = peer.request(l::method::FIND, &json!({"text": id})).await?;
    if let Some(n) = found_on(&found, id) {
        return Ok(Some(n));
    }
    // Long gone from every list: the summaries remember where it ran.
    let hits: Value = peer.request(l::method::SUMMARIES_SEARCH, &json!({"session": id, "limit": 1})).await?;
    let list = hits["summaries"].as_array().or(hits.as_array()).cloned().unwrap_or_default();
    match list.iter().find_map(|h| h["node"].as_str()) {
        Some(n) => Ok(Some(n.to_string())),
        None => Err(unknown()),
    }
}

/// The tab session `id` last had, as the control plane's index of every session (`find`) lists it: none when the plane
/// isn't reachable within a few seconds or names none.
async fn plane_tab(node: &Node, id: &str) -> Option<String> {
    let peer = node.link.peer().await?;
    let found: Value =
        tokio::time::timeout(secs(5), peer.request(l::method::FIND, &json!({"text": id}))).await.ok()?.ok()?;
    tab_in_find(&found, id, &node.name)
}

/// The tab `find`'s answer gives session `id` on node `on` (an exact match of both: a resume gets here only when this
/// node's own harness found the session, and another node's record of a copied ID mustn't name it): never a name that
/// isn't a session's (empty, reserved, the ID itself, too long, an address).
fn tab_in_find(found: &Value, id: &str, on: &str) -> Option<String> {
    let s = found["sessions"]
        .as_array()?
        .iter()
        .find(|s| s["sessionId"].as_str() == Some(id) && s["node"].as_str() == Some(on))?;
    let tab = s["tab"].as_str().or(s["meta"]["tab"].as_str())?;
    (!tab.is_empty() && tab != id && tab.len() <= 128 && !tab.contains('@') && !ext::reserved_session_tab(tab))
        .then(|| tab.to_string())
}

/// The node `find`'s answer lists session `id` on: only an exact match of its ID.
fn found_on(found: &Value, id: &str) -> Option<String> {
    found["sessions"]
        .as_array()?
        .iter()
        .find(|s| s["sessionId"].as_str() == Some(id))
        .and_then(|s| s["node"].as_str())
        .map(str::to_string)
}

/// Where a stored session worked, from the harness plugins that can say.
async fn locate(node: &Node, id: &str) -> Result<Located, RpcError> {
    for p in &node.plugins {
        if !p.roles().await.harness.is_some_and(|h| h.locate) {
            continue;
        }
        let Some(peer) = p.peer().await else { continue };
        if let Ok(found) =
            peer.request_within::<_, Located>(ext::method::HARNESS_LOCATE, &json!({"sessionId": id}), secs(10)).await
        {
            return Ok(found);
        }
    }
    Err(RpcError::new(code::UNKNOWN_SESSION, format!("{} doesn't know session {id}", node.name)))
}

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

/// Tabs a start on this node is opening now, from its checks until its session is listed.
static STARTING: std::sync::LazyLock<std::sync::Mutex<HashSet<String>>> = std::sync::LazyLock::new(Default::default);

/// A tab held for one start: two starts of the same tab at once would each take the other's session for its own.
pub(crate) struct Starting(String);

impl Drop for Starting {
    fn drop(&mut self) {
        STARTING.lock().expect("starting").remove(&self.0);
    }
}

/// Whether a start on this node is opening `tab` now.
pub fn starting_tab(tab: &str) -> bool {
    STARTING.lock().expect("starting").contains(tab)
}

pub(crate) fn claim_tab(tab: &str) -> Result<Starting, RpcError> {
    if !STARTING.lock().expect("starting").insert(tab.to_string()) {
        return Err(RpcError::refused(format!("a session is already starting in a tab named {tab}")));
    }
    Ok(Starting(tab.to_string()))
}

/// Start or resume a session here. `from` is who asked (`<tab>@<node>`, `person:<handle>`), or none for a shell on
/// this node: the first prompt's turn is theirs. `served`: the control plane asked for it (`link/session_serve`).
pub async fn here(
    node: &Arc<Node>,
    spec: StartSpec,
    from: Option<&str>,
    served: bool,
) -> Result<SessionStarted, RpcError> {
    let mut plan = plan(node, &spec).await?;
    // A start a plane the node doesn't trust asked for opens only in a folder its agent already trusts, which only this
    // node's user can write: checked before anything is made there (sc-10787).
    let untrusted_start = served && crate::hosted::untrusted(node);
    if untrusted_start && !plan.interview {
        crate::folder_trust::already_trusted(node, &plan.harness, &plan.cwd).await?;
    }
    // Held until the session is listed (or the start gives up): a second start of this tab is refused meanwhile.
    let _starting = claim_tab(&plan.tab)?;
    // Where the harness plugin creates sessions, the tab then opens on this one by its ID.
    // A chat opens Claude Code in its manager's own chat, which knows nothing of a thread another harness's plugin
    // makes (Codex's daemon) or runs itself.
    if spec.surface.as_deref() == Some("chat") && plan.harness != "claude" {
        return Err(RpcError::refused(format!("only Claude Code opens as a chat, not {}", plan.harness)));
    }
    let created = create(node, &spec, &mut plan).await?;
    tracing::info!(
        tab = %plan.tab,
        harness = %plan.harness,
        resume = ?spec.resume,
        through_plugin = created.is_some(),
        "{} a session",
        if spec.resume.is_some() { "resuming" } else { "starting" }
    );
    // A session its harness plugin runs itself (an ACP agent in its host) has no terminal: no tab opens.
    if let Some(plugin) = host_of(node, &plan.harness).await {
        let (id, name) = created.ok_or_else(|| RpcError::internal(format!("{plugin} made no session")))?;
        return started_hosted(node, &spec, plan, &plugin, id, name, from).await;
    }
    let manager = manager(node, spec.manager.as_deref()).await?;
    let chat = match spec.surface.as_deref() {
        None | Some("terminal") => false,
        Some("chat") if manager.roles().await.session_manager.is_some_and(|r| r.chat) => true,
        Some("chat") => {
            return Err(RpcError::refused(format!(
                "{} can't open a session as a chat, only in a terminal (Orca's can)",
                manager.name()
            )));
        }
        Some(other) => return Err(RpcError::invalid_params(format!("surface is chat or terminal, not {other}"))),
    };
    let peer = manager.peer().await.ok_or_else(|| RpcError::refused(format!("{} isn't running", manager.name())))?;
    // Trusting the folder comes last before opening (the agent reads it as it starts), and is taken back if the
    // session doesn't open.
    // Never for an interview: its folder stays untrusted, so nothing in it would load. Never for a start a plane the
    // node doesn't trust asked for (checked above): trusting a folder it picked would load that folder's hooks and MCP
    // servers, now and in every later session there.
    let trusted = if plan.interview || untrusted_start {
        vec![]
    } else {
        crate::folder_trust::prepare(node, &plan.harness, &plan.cwd).await?
    };
    // A harness that made the thread itself (Codex's daemon) takes the first prompt through its own channel once the
    // session is listed: typed into the pane, it can land in a screen the agent shows first (Codex's hooks review on a
    // resume) and be lost (sc-8652).
    let through_harness = created.is_some();
    // The account it runs on: the one with the most room, so its first request doesn't meet a spent account's limit
    // (sc-9546). Never for an interview, which runs on its own key.
    // A chat runs on the account its manager picks: Orca takes account folders for one, never a token.
    let env = if plan.interview || chat {
        Default::default()
    } else {
        crate::accounts::start_env(node, &plan.harness, spec.resume.as_deref()).await
    };
    let open = OpenSession {
        label: plan.tab.clone(),
        cwd: plan.cwd.clone(),
        harness: plan.harness.clone(),
        args: plan.args.clone(),
        prompt: if through_harness { None } else { spec.prompt.clone() },
        env,
        surface: chat.then(|| "chat".to_string()),
    };
    // Watch for the session before opening it, so its first listing isn't missed; the sessions listed before it
    // opened aren't it.
    let changes = node.registry.subscribe();
    let before: HashSet<String> = node.registry.all().await.into_iter().map(|s| s.session_id).collect();
    let opened_at = jiff::Timestamp::now();
    let opened: OpenedSession = match peer.request_within(ext::method::SESSION_OPEN, &open, secs(140)).await {
        Ok(o) => o,
        Err(e) => {
            crate::folder_trust::unprepare(node, &trusted, &plan.harness, &plan.cwd).await;
            return Err(if e.code == code::METHOD_NOT_FOUND {
                RpcError::refused(format!("{} can't open sessions", manager.name()))
            } else {
                left_open(e, &node.name, &plan.tab)
            });
        }
    };
    let known = created.as_ref().map(|(id, _)| id.as_str());
    let session_id = listed(node, manager.name(), &opened, &plan, &before, opened_at, changes, known)
        .await
        .or(opened.session_id.clone())
        .filter(|id| !id.starts_with('@'));
    if let (Some((id, name)), Some(listed)) = (&created, &session_id)
        && id == listed
    {
        node.registry.alias(name, id, &format!("start:{}", manager.name()));
    }
    // A session not listed under its harness's ID yet (its plugin is still loading a long thread, or it runs outside
    // the plugin) is still its pane, whose screen can be read: what's checked below covers it too (sc-12601).
    if let Some((id, name)) = &created
        && session_id.as_deref() != Some(id.as_str())
    {
        tracing::warn!(session = %id, tab = %plan.tab, "{}'s plugin hadn't listed the session yet: it joins once it does", plan.harness);
        crate::start_screen::join_later(node, manager.name(), &opened.address, id, name);
    }
    let on_screen = crate::start_screen::on_screen(&node.registry, session_id.as_deref(), &opened.address).await;
    // Codex 0.177.1 opens its status panel at launch: closed before any prompt goes in (sc-12563).
    crate::codex_panel::close_at_launch(node, &peer, &plan.harness, Some(&on_screen)).await;
    if let Some(why) = at_startup_screen(node, &peer, &plan.harness, Some(&on_screen)).await {
        // The session has opened, so this isn't a start that didn't happen (sc-9944).
        let mut refused = RpcError::refused(format!("{why}. The tab {} is left open for it", plan.tab));
        refused.data = Some(serde_json::json!({"mayHaveArrived": true}));
        return Err(left_open(refused, &node.name, &plan.tab));
    }
    let mut prompt_error = opened.prompt_error.clone();
    let mut prompt_delivered = None;
    // the first prompt may or may not have gone in: neither delivered nor not
    let mut unsure = false;
    if through_harness && let Some(prompt) = spec.prompt.clone() {
        match session_id.clone() {
            Some(id) => {
                match first_prompt_through_harness(node, &id, &prompt).await {
                    // The turn is the starter's (detail start), not a message's.
                    Ok(None) => {
                        node.registry.note_turn(&id, start_turn(from, opened_at)).await;
                        prompt_delivered = Some(true);
                    }
                    Ok(Some(why)) => {
                        prompt_error = Some(why);
                        unsure = true;
                    }
                    Err(e) => {
                        tracing::warn!(tab = %plan.tab, "the session started but its first prompt didn't go in: {e}");
                        prompt_error = Some(e);
                    }
                }
            }
            None => prompt_error = Some("the session didn't show up in time to take its first prompt".into()),
        }
    } else if let Some(e) = &opened.prompt_error {
        tracing::warn!(tab = %plan.tab, "the session started but its first prompt didn't go in: {e}");
    } else if let Some(prompt) = spec.prompt.clone()
        && let Some(id) = session_id.clone()
    {
        node.registry.note_starting(&id, opened_at, FIRST_TURN_WAIT);
        // The first prompt is the starter's: a message from the session that started it, a person's when a person
        // did (or their shell). The harness's "typed" for it, when Claude Code takes it, doesn't replace that.
        node.registry.note_turn(&id, start_turn(from, opened_at)).await;
        // The answer says whether the turn started (sc-8854): waited for here, a few seconds in the usual case.
        prompt_delivered = Some(make_sure_submitted(node.clone(), id, opened_at, prompt).await);
    }
    if prompt_error.is_some() && !unsure {
        prompt_delivered = Some(false);
    }
    let model_error =
        crate::start_model::check(node, &plan.harness, spec.model.as_deref(), &session_id, prompt_delivered).await;
    Ok(SessionStarted {
        node: node.name.clone(),
        tab: plan.tab,
        address: opened.address,
        session_id,
        prompt_error,
        prompt_delivered,
        tier: None,
        tier_error: None,
        model_error,
        sealed_tab: None,
    })
}

/// A start that opened its tab but stopped at a screen waiting for a person (`data.mayHaveArrived`) names that tab, so
/// whoever asked can open its terminal: the control plane picks the name when the person gives none (sc-12519).
fn left_open(mut e: RpcError, node: &str, tab: &str) -> RpcError {
    if let Some(d) = e.data.as_mut().and_then(Value::as_object_mut)
        && d.get("mayHaveArrived") == Some(&Value::Bool(true))
    {
        d.insert("node".into(), node.into());
        d.insert("tab".into(), tab.into());
    }
    e
}

/// The harness plugin that runs sessions of `harness` itself, with no terminal, if one does: its name.
async fn host_of(node: &Node, harness: &str) -> Option<String> {
    for p in &node.plugins {
        let role = p.roles().await.harness;
        if role.is_some_and(|r| r.hosts && r.create && r.harnesses.iter().any(|h| h == harness)) {
            return Some(p.name().to_string());
        }
    }
    None
}

/// A session its harness plugin made and runs itself: once the node lists it, it gets its start's name, and its first
/// prompt goes in through the plugin, as a message to it would.
async fn started_hosted(
    node: &Arc<Node>,
    spec: &StartSpec,
    plan: Plan,
    plugin: &str,
    id: String,
    name: String,
    from: Option<&str>,
) -> Result<SessionStarted, RpcError> {
    let opened_at = jiff::Timestamp::now();
    let deadline = std::time::Instant::now() + secs(30);
    while node.registry.get(&id).await.is_none() && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    node.registry.alias(&name, &id, &format!("start:{plugin}"));
    let mut prompt_error = None;
    let mut prompt_delivered = None;
    if let Some(prompt) = spec.prompt.clone() {
        match first_prompt_through_harness(node, &id, &prompt).await {
            Ok(None) => {
                node.registry.note_turn(&id, start_turn(from, opened_at)).await;
                prompt_delivered = Some(true);
            }
            Ok(Some(unsure)) => prompt_error = Some(unsure),
            Err(e) => {
                tracing::warn!(tab = %plan.tab, "the session started but its first prompt didn't go in: {e}");
                prompt_error = Some(e);
                prompt_delivered = Some(false);
            }
        }
    }
    tracing::info!(session = %id, tab = %plan.tab, harness = %plan.harness, "started a session with no terminal");
    Ok(SessionStarted {
        node: node.name.clone(),
        tab: plan.tab,
        address: String::new(),
        session_id: Some(id),
        prompt_error,
        prompt_delivered,
        tier: None,
        tier_error: None,
        model_error: None,
        sealed_tab: None,
    })
}

/// How long a start waits for a harness to take its first prompt (the session listed, its harness's channel ready).
const FIRST_PROMPT_THROUGH_HARNESS: Duration = Duration::from_secs(60);

/// Give a just-started session its first prompt through its harness plugin (as any message to it goes), as soon as
/// the harness knows the session, trying again until [`FIRST_PROMPT_THROUGH_HARNESS`]. The prompt goes in as it is:
/// a session's prompt was already written as a message from it.
/// None once it went in; `Some(why)` when it may have, or may not (the harness didn't answer in time): it isn't tried
/// again, since that could deliver it twice.
async fn first_prompt_through_harness(node: &Arc<Node>, id: &str, prompt: &str) -> Result<Option<String>, String> {
    let deadline = std::time::Instant::now() + FIRST_PROMPT_THROUGH_HARNESS;
    let mut last = "its harness didn't take it".to_string();
    // One ID for every try: a try that timed out may have gone in, and the node never delivers an ID twice (sc-9944).
    let delivery_id = format!("start-{}", uuid_like());
    while std::time::Instant::now() < deadline {
        if let Some(s) = node.registry.get(id).await
            && s.harness_plugin.is_some()
        {
            let d = ext::Deliver {
                session_id: s.session_id.clone(),
                address: s.meta.address.clone().unwrap_or_default(),
                delivery_id: delivery_id.clone(),
                kind: ext::DeliveryKind::Wake,
                subkind: Some("start".into()),
                untrusted: false,
                from: ext::From { label: "start".into(), ..Default::default() },
                text: prompt.to_string(),
                body: None,
                meta: None,
            };
            match crate::deliver::deliver(node, &s, &d, true, crate::deliver::Hold::default()).await {
                Ok(_) => return Ok(None),
                // it may have gone in: trying again would only be refused, or could deliver it twice
                Err(e) if !crate::deliver::not_delivered(&e) => {
                    tracing::warn!(session = %id, "its first prompt may not have arrived: {}", e.message);
                    return Ok(Some(format!("its first prompt may or may not have gone in: {}", e.message)));
                }
                Err(e) => last = e.message,
            }
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    Err(last)
}

/// A delivery ID of its own.
fn uuid_like() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    format!("{}-{}", jiff::Timestamp::now().as_millisecond(), N.fetch_add(1, Ordering::Relaxed))
}

/// Why another agent than Claude Code, just opened, waits for a person: a start-up screen on its pane (Codex's hooks
/// review or sign-in, Gemini CLI's sign-in), which its session manager takes for ready. The screen shows as the
/// session's `startup` prompt at once. Claude Code's own are its session manager's to report (sc-8106).
async fn at_startup_screen(
    node: &Node,
    peer: &fleetlayer_plugin::Peer,
    harness: &str,
    session_id: Option<&str>,
) -> Option<String> {
    if harness == "claude" {
        return None;
    }
    let s = node.registry.get(session_id?).await?;
    let shown = crate::act::screen(peer, s.manager_session_id(), false).await.ok()?;
    let why = crate::act::startup_reason(&shown)?;
    if let Some(p) = crate::act::read_startup(&shown) {
        let expected = s.meta.blocked_prompt().map(|p| p.id.clone());
        node.registry.set_startup_prompt(&s.session_id, expected.as_deref(), p).await;
    }
    Some(why)
}

/// What will run: the tab, folder, harness and the agent's arguments.
#[derive(Debug, PartialEq)]
struct Plan {
    tab: String,
    cwd: String,
    harness: String,
    args: Vec<String>,
    /// An interview: its folder isn't marked trusted, and its arguments are the profile's alone.
    interview: bool,
}

/// The tools of Fleetlayer's MCP server an interviewer's session gets (sc-9183): its reply to its guest and its
/// note. Nothing else of the server's, and none of the harness's own.
pub const INTERVIEWER_TOOLS: &[&str] = &["reply", "note"];

/// Whether this start is an interview, refused unless it's the `interviewer` profile on a node with
/// `role: interviewer`, fresh (no resume; a handoff arrives as a start without the profile), in Claude Code, with none of the fleet's
/// instructions in the node's home and nothing in its folder.
fn interviewer(node: &Node, spec: &StartSpec) -> Result<bool, RpcError> {
    let on = node.role == Some(crate::config::NodeRole::Interviewer);
    match (on, spec.profile.as_deref()) {
        (false, None) => Ok(false),
        (false, Some(p)) => {
            Err(RpcError::refused(format!("the {p} profile starts only on a node with role: interviewer")))
        }
        (true, None) => Err(RpcError::refused(format!(
            "{} is an interviewer node: it starts only a guest door's interviews (the interviewer profile)",
            node.name
        ))),
        (true, Some(p)) if p != "interviewer" => Err(RpcError::refused(format!("no profile called {p}"))),
        (true, Some(_)) => {
            if spec.resume.is_some() {
                return Err(RpcError::refused("an interviewer node starts each interview fresh: it resumes nothing"));
            }
            if spec.harness.as_deref().is_some_and(|h| h != "claude") {
                return Err(RpcError::refused("an interview runs in Claude Code (harness claude)"));
            }
            for f in [".claude/CLAUDE.md", ".claude/skills", ".claude/settings.json", ".codex/AGENTS.md"] {
                if node.home.join(f).exists() {
                    return Err(RpcError::refused(format!(
                        "{} is an interviewer node but ~/{f} exists: an interview reads nothing of the fleet's, so \
                         remove it (and set instructions: false and skills: false in node.yaml)",
                        node.name
                    )));
                }
            }
            let key = interviewer_key(node);
            if std::fs::metadata(&key).map(|m| m.len() == 0).unwrap_or(true) {
                return Err(RpcError::refused(format!(
                    "{} is an interviewer node but has no API key for its interviews: put one with a spending limit (never \
                     one of the fleet's Claude accounts) in {}, readable only by its Unix user",
                    node.name,
                    key.display()
                )));
            }
            Ok(true)
        }
    }
}

/// The API key an interviewer node's interviews run on: a file of its own Unix user's, read by Claude Code's
/// `apiKeyHelper` (bare mode takes nothing else), never an environment the fleet's other agents share.
pub fn interviewer_key(node: &Node) -> std::path::PathBuf {
    node.home.join(".config/fleetlayer/interviewer-api-key")
}

/// An interview's arguments, built here alone: none of node.yaml's for the harness (they may switch approvals off),
/// none of the caller's. Bare mode (no hooks, plugins, auto memory, CLAUDE.md or OAuth sign-in: it runs on an API key
/// only, never the fleet's Claude accounts), no tools of its own, only Fleetlayer's server, and only its two tools
/// allowed, no slash commands or skills, and no settings but these.
fn interviewer_args(tab: &str, spec: &StartSpec, cli: &str, key: &std::path::Path) -> Result<Vec<String>, RpcError> {
    let name = fleetlayer_protocol::mcp::SERVER_NAME;
    let allowed: Vec<String> = INTERVIEWER_TOOLS.iter().map(|t| format!("mcp__{name}__{t}")).collect();
    let mcp = json!({"mcpServers": {name: {"type": "stdio", "command": cli, "args": ["mcp", "serve"]}}});
    let quoted = format!("'{}'", key.to_string_lossy().replace('\'', "'\\''"));
    let settings = json!({"disableAllHooks": true, "autoMemoryEnabled": false, "enableAllProjectMcpServers": false,
        "permissions": {"defaultMode": "default", "allow": allowed}, "apiKeyHelper": format!("cat {quoted}")});
    let mut a: Vec<String> =
        vec!["--name".into(), tab.into(), "--bare".into(), "--permission-mode".into(), "default".into()];
    a.extend(["--tools".into(), String::new(), "--strict-mcp-config".into(), "--mcp-config".into(), mcp.to_string()]);
    a.extend(["--setting-sources".into(), String::new(), "--settings".into(), settings.to_string()]);
    a.extend(["--disable-slash-commands".into(), "--allowedTools".into(), allowed.join(",")]);
    a.extend(model_args("claude", spec.model.as_deref(), spec.effort.as_deref())?);
    Ok(a)
}

/// An interview's folder holds nothing (no `.claude/`, `CLAUDE.md`, `.mcp.json` or anything else a session would
/// read): the node empties it when an interview ends.
fn empty_folder(cwd: &str) -> Result<(), RpcError> {
    let mut d = std::fs::read_dir(cwd).map_err(|e| RpcError::refused(format!("{cwd}: {e}")))?;
    if d.next().is_some() {
        return Err(RpcError::refused(format!("an interview's folder must be empty, and {cwd} isn't")));
    }
    Ok(())
}

async fn plan(node: &Node, spec: &StartSpec) -> Result<Plan, RpcError> {
    let preset_spec = with_preset(node, spec)?;
    let spec = &preset_spec;
    let interview = interviewer(node, spec)?;
    let running = node.registry.all().await.into_iter().filter(Session::running).collect::<Vec<_>>();
    let (tab, cwd, harness) = match &spec.resume {
        None => {
            let tab = spec.tab.clone().ok_or_else(|| RpcError::invalid_params("name the tab with --tab"))?;
            let cwd = if interview {
                // An interview's folder is the node's own, never the caller's: `~/interview`, made when missing.
                let d = node.home.join("interview");
                std::fs::create_dir_all(&d).map_err(|e| RpcError::refused(format!("{}: {e}", d.display())))?;
                d.to_string_lossy().into_owned()
            } else {
                spec.cwd.clone().ok_or_else(|| RpcError::invalid_params("say where with --cwd"))?
            };
            (tab, cwd, spec.harness.clone().unwrap_or_else(|| "claude".into()))
        }
        Some(id) => {
            if let Some(s) = running.iter().find(|s| &s.session_id == id) {
                return Err(RpcError::refused(format!(
                    "that session is already running, in a tab named {}",
                    s.tab().unwrap_or("(no name)")
                )));
            }
            let known = node.registry.get(id).await;
            let located = match known.as_ref().and_then(|s| s.cwd.clone()) {
                Some(cwd) => Some(Located {
                    cwd,
                    harness: known.as_ref().and_then(|s| s.meta.harness.clone()).unwrap_or_else(|| "claude".into()),
                }),
                None => locate(node, id).await.ok(),
            };
            let cwd = spec.cwd.clone().or(located.as_ref().map(|l| l.cwd.clone())).ok_or_else(|| {
                RpcError::new(code::UNKNOWN_SESSION, format!("{} doesn't know where session {id} worked", node.name))
            })?;
            let harness = spec.harness.clone().or(located.map(|l| l.harness)).unwrap_or_else(|| "claude".into());
            // Its old tab, from the registry while it remembers the session, else as the node kept it (sc-10739), else
            // as the control plane's index of every session has it (sc-13035: a session this node kept no name for
            // came back as "resumed <id>"), unless another session runs under that name now.
            let mut old =
                known.as_ref().and_then(|s| s.tab().map(str::to_string)).or_else(|| crate::last_tabs::of(node, id));
            if old.is_none() && spec.tab.is_none() {
                old = plane_tab(node, id).await;
            }
            let old = old.filter(|t| !running.iter().any(|s| s.tab() == Some(t.as_str())));
            let tab = spec
                .tab
                .clone()
                .or(old)
                .unwrap_or_else(|| format!("resumed {}", id.chars().take(8).collect::<String>()));
            (tab, cwd, harness)
        }
    };
    // A harness named by the caller must be one this node's plugins speak for, here as on the control plane (which
    // checks every start it routes, but a start on the caller's own node never reaches it): a session manager runs the
    // harness's name as a program, and node.yaml's arguments for it (its permission mode) are found by that name, so
    // another name would run any program, without the mode the person set. An interview is checked above.
    if !interview && let Some(h) = &spec.harness {
        let offered = node.registry.harnesses();
        if !offered.iter().any(|o| &o.name == h) {
            let names: Vec<&str> = offered.iter().map(|o| o.name.as_str()).collect();
            let offers = if names.is_empty() { "none".to_string() } else { names.join(", ") };
            return Err(RpcError::refused(format!(
                "{} doesn't offer the harness {h:?} (it offers: {offers})",
                node.name
            )));
        }
    }
    check_tab(&tab)?;
    if running.iter().any(|s| s.tab() == Some(&tab)) {
        return Err(RpcError::refused(format!("a session is already running in a tab named {tab} on {}", node.name)));
    }
    if spec.resume.is_none() && !interview {
        crate::scratch_dir::make(&cwd, &node.home)?;
    }
    let cwd = check_dir(&cwd, &node.home)?;
    if interview {
        empty_folder(&cwd)?;
        let args = interviewer_args(&tab, spec, &cli_path(), &interviewer_key(node))?;
        return Ok(Plan { tab, cwd, harness, args, interview });
    }
    // A harness plugin that creates sessions (Codex) gives the session Fleetlayer's tools itself: a flag would make
    // Codex leave its daemon, where nothing outside can reach it.
    let creates = creator(node, &harness).await.is_some();
    // A session its plugin runs itself has no command line: the agent's program and arguments are the plugin's config.
    let args = if let Some(plugin) = host_of(node, &harness).await {
        if spec.model.is_some() || spec.effort.is_some() {
            return Err(RpcError::invalid_params(format!(
                "{harness} runs in {plugin}, which takes no --model or --effort: set them in the agent's arguments in \
                 node.yaml"
            )));
        }
        vec![]
    } else {
        build_args(node, &harness, &tab, spec.resume.as_deref(), spec, !creates)?
    };
    Ok(Plan { tab, cwd, harness, args, interview })
}

/// The start with its preset (`presets:` in node.yaml) filled in: the preset's harness, model and effort, which a
/// harness, model or effort given beside it must match. Only a new session takes a preset.
fn with_preset(node: &Node, spec: &StartSpec) -> Result<StartSpec, RpcError> {
    let Some(name) = &spec.preset else { return Ok(spec.clone()) };
    let p = preset(node, name)?;
    if spec.resume.is_some() {
        return Err(RpcError::invalid_params("a preset is for a new session, not a resume"));
    }
    fn agree(what: &str, given: &Option<String>, preset: &Option<String>, name: &str) -> Result<(), RpcError> {
        match (given, preset) {
            (Some(g), Some(p)) if g != p => {
                Err(RpcError::invalid_params(format!("the preset {name} runs {what} {p}, not {g}: leave --{what} out")))
            }
            _ => Ok(()),
        }
    }
    agree("harness", &spec.harness, &Some(p.harness.clone()), name)?;
    agree("model", &spec.model, &p.model, name)?;
    agree("effort", &spec.effort, &p.effort, name)?;
    let mut out = spec.clone();
    out.harness = Some(p.harness.clone());
    out.model = spec.model.clone().or(p.model.clone());
    out.effort = spec.effort.clone().or(p.effort.clone());
    Ok(out)
}

/// One of the node's presets by name.
fn preset<'a>(node: &'a Node, name: &str) -> Result<&'a crate::config::PresetConfig, RpcError> {
    node.presets.iter().find(|p| p.name == name).ok_or_else(|| {
        let names: Vec<&str> = node.presets.iter().map(|p| p.name.as_str()).collect();
        let offers = if names.is_empty() { "none".to_string() } else { names.join(", ") };
        RpcError::invalid_params(format!("{} has no preset {name:?} (it has: {offers})", node.name))
    })
}

/// The agent's arguments: the node's own for the harness, then the model, the session's ID when it's resumed, and
/// Fleetlayer's MCP server where `with_mcp`.
fn build_args(
    node: &Node,
    harness: &str,
    tab: &str,
    resume: Option<&str>,
    spec: &StartSpec,
    with_mcp: bool,
) -> Result<Vec<String>, RpcError> {
    let mut own = own_args(node, harness, spec);
    // A preset's own arguments come after the harness's.
    if let Some(name) = &spec.preset {
        let p = preset(node, name)?;
        if !p.args.is_empty() && !with_mcp {
            // with_mcp is off when a harness plugin creates the session (Codex, through its daemon): its command line
            // only attaches to what the daemon made, so arguments there would change nothing.
            return Err(RpcError::invalid_params(format!(
                "the preset {name} has args, and {harness}'s sessions are made by its plugin, which doesn't take them: \
                 give it a model and effort only"
            )));
        }
        own.extend(p.args.iter().cloned());
    }
    let mut args = agent_args(harness, &own, tab, resume)?;
    let mut ours = model_args(harness, spec.model.as_deref(), spec.effort.as_deref())?;
    ours.extend(start_args(harness));
    if node.mcp_server && with_mcp {
        match harness {
            "pi" => ours.extend(pi_mcp_args(&node.home, &cli_path())?),
            h => ours.extend(mcp_args(h, &cli_path())),
        }
    }
    args.splice(own.len()..own.len(), ours);
    Ok(args)
}

/// The harness's own arguments from node.yaml for this start. A chat's manager runs the agent in the permission mode the
/// chat's own settings pick (Orca's), as with a chat the person opens there: node.yaml's permission mode is for
/// terminals and goes unused (sc-12206). Every other argument still goes, and the manager refuses one a chat can't
/// take, so a restriction is never dropped.
fn own_args(node: &Node, harness: &str, spec: &StartSpec) -> Vec<String> {
    let own = node.harnesses.get(harness).map(|h| h.args.clone()).unwrap_or_default();
    if spec.surface.as_deref() == Some("chat") { without_permission_mode(&own) } else { own }
}

/// `args` without the flags that set Claude Code's permission mode.
fn without_permission_mode(args: &[String]) -> Vec<String> {
    let mut out = vec![];
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--dangerously-skip-permissions" | "--allow-dangerously-skip-permissions" => {}
            "--permission-mode" => {
                it.next();
            }
            a if a.starts_with("--permission-mode=") => {}
            _ => out.push(a.clone()),
        }
    }
    out
}

/// The harness plugin that creates sessions of `harness` through the agent's own API, if one runs.
async fn creator(node: &Node, harness: &str) -> Option<fleetlayer_plugin::Peer> {
    for p in &node.plugins {
        let role = p.roles().await.harness;
        if role.is_some_and(|r| r.create && r.harnesses.iter().any(|h| h == harness)) {
            return p.peer().await;
        }
    }
    None
}

/// A new session for this start, created by its harness plugin before the tab opens (Codex: a thread made through
/// its daemon). Answers its ID, and the name its MCP server calls it by (`FLEETLAYER_SESSION_ID`), which becomes an
/// alias of the ID once it's listed. `None` where no plugin creates sessions of the harness.
///
/// For a resume the plugin opens the existing session the same way, however it first started (Codex: thread/resume
/// on its daemon, so the TUI that resumes it joins the plugin, sc-12601), giving it Fleetlayer's MCP server again
/// (Codex keeps a thread's config only while its daemon runs); if that fails, the session still resumes, outside it.
async fn create(node: &Node, spec: &StartSpec, plan: &mut Plan) -> Result<Option<(String, String)>, RpcError> {
    let Some(peer) = creator(node, &plan.harness).await else { return Ok(None) };
    let name = format!("@start-{}-{}", std::process::id(), jiff::Timestamp::now().as_nanosecond());
    let mcp = node.mcp_server.then(|| {
        let mut env = std::collections::BTreeMap::new();
        env.insert("FLEETLAYER_SESSION_ID".to_string(), name.clone());
        env.insert("FLEETLAYER_SOCKET".to_string(), node.socket.to_string_lossy().into_owned());
        for k in ["FLEETLAYER_INSTANCE", "XDG_RUNTIME_DIR", "FLEETLAYER_LEASES"] {
            if let Some(v) = std::env::var(k).ok().filter(|v| !v.is_empty()) {
                env.insert(k.to_string(), v);
            }
        }
        ext::McpServer { command: cli_path(), args: vec!["mcp".into(), "serve".into()], env }
    });
    let req = ext::HarnessCreate {
        harness: plan.harness.clone(),
        cwd: plan.cwd.clone(),
        name: Some(plan.tab.clone()),
        mcp,
        resume: spec.resume.clone(),
        args: own_args(node, &plan.harness, spec),
    };
    let r = peer.request_within::<_, ext::HarnessCreated>(ext::method::HARNESS_CREATE, &req, secs(30)).await;
    let created = match (r, &spec.resume) {
        (Ok(c), _) => c,
        (Err(e), Some(id)) => {
            tracing::warn!(session = %id, tab = %plan.tab, "resumed without Fleetlayer's tools: {}", e.message);
            return Ok(None);
        }
        (Err(e), None) => return Err(e),
    };
    // The plugin resumes the session it was asked to, never another.
    if spec.resume.as_ref().is_some_and(|id| *id != created.session_id) {
        return Err(RpcError::internal(format!(
            "{}'s plugin answered a resume of {} with {}",
            plan.harness,
            spec.resume.as_deref().unwrap_or_default(),
            created.session_id
        )));
    }
    if host_of(node, &plan.harness).await.is_none() {
        plan.args = build_args(node, &plan.harness, &plan.tab, Some(&created.session_id), spec, false)?;
        plan.args.extend(attach_args(&plan.harness));
    }
    Ok(Some((created.session_id, name)))
}

/// What every start of the harness takes so that it never waits on a screen of its own before its first prompt. Codex:
/// no check for a newer version as it starts (`check_for_update_on_startup`, for this start only). After Codex updated
/// itself (0.177 to 0.178), a start stopped on its "Update available" prompt and its session never began (sc-13257).
/// Codex still updates as it's set to (`codex update`, its daemon's own updates); only the prompt is skipped.
fn start_args(harness: &str) -> Vec<String> {
    match harness {
        "codex" => vec!["-c".into(), "check_for_update_on_startup=false".into()],
        _ => vec![],
    }
}

/// How the tab's agent joins the session its plugin made, past the arguments that resume it. Codex: the TUI is pointed
/// at the daemon itself (`--remote unix://`, the daemon's default socket). Left to find the daemon on its own, the TUI
/// probes the socket briefly and, when the daemon is slow to answer (busy starting other threads) or speaks another
/// version, quietly runs an embedded server instead. That server can't write a thread the daemon holds ("thread-store
/// conflict ... already has an active writer"), so the tab showed "This conversation is open in another app" and took
/// no input while the plugin's messages still worked. Pointed at the daemon, the TUI joins it or says why it can't.
fn attach_args(harness: &str) -> Vec<String> {
    match harness {
        "codex" => vec!["--remote".into(), "unix://".into()],
        _ => vec![],
    }
}

/// The `fleetlayer` CLI beside this node's binary (a release installs them together), else the one on `PATH`.
fn cli_path() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|e| Some(e.parent()?.join("fleetlayer")))
        .filter(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "fleetlayer".into())
}

/// What `fleetlayer mcp serve` reads from the session's environment, which Codex doesn't pass a stdio server unless
/// named: where the node's socket is, the session's address (the session manager's pane) and its leases authority.
const CODEX_MCP_ENV: [&str; 6] = [
    "FLEETLAYER_SESSION_ADDRESS",
    "HERDR_PANE_ID",
    "FLEETLAYER_SOCKET",
    "FLEETLAYER_INSTANCE",
    "XDG_RUNTIME_DIR",
    "FLEETLAYER_LEASES",
];

/// The arguments that give a session Fleetlayer's own MCP tools (`fleetlayer mcp serve`, `crate::mcp_server`) for the
/// harnesses that take an MCP server on the command line, added to the person's own servers. Nothing for the rest
/// (`docs/harnesses.md`).
/// Whether a session of `harness` the node starts or resumes gets Fleetlayer's MCP tools.
pub(crate) fn takes_mcp(harness: &str) -> bool {
    harness == "pi" || !mcp_args(harness, "fleetlayer").is_empty()
}

/// pi takes an MCP server for one session from an extension (`pi.registerMcpServer`), loaded with `-e`: a small file
/// the node writes in its own state folder, naming the CLI and passing on the variables the relay needs (pi starts a
/// server with only a minimal environment, as Codex does). Nothing in the person's pi config changes.
fn pi_mcp_args(home: &std::path::Path, cli: &str) -> Result<Vec<String>, RpcError> {
    let dir = home.join(".local/state/fleetlayer/harness");
    let path = dir.join("pi-mcp.ts");
    let source = pi_mcp_extension(cli);
    let write = || -> std::io::Result<()> {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
        if std::fs::read_to_string(&path).is_ok_and(|s| s == source) {
            return Ok(());
        }
        // A fresh file renamed into place, so a symbolic link left there is replaced, never written through.
        let tmp = dir.join(format!(".pi-mcp.ts.{}", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
        std::io::Write::write_all(&mut f, source.as_bytes())?;
        std::fs::rename(&tmp, &path)
    };
    write().map_err(|e| RpcError::internal(format!("writing pi's extension for Fleetlayer's tools: {e}")))?;
    Ok(vec!["-e".into(), path.to_string_lossy().into_owned()])
}

fn pi_mcp_extension(cli: &str) -> String {
    let cli = serde_json::Value::String(cli.to_string()).to_string();
    let vars = serde_json::to_string(&CODEX_MCP_ENV).unwrap_or_default();
    format!(
        "// Written by the Fleetlayer node for the pi sessions it starts: Fleetlayer's MCP tools in this session.\n\
         // Part of Fleetlayer (Apache-2.0).\n\
         export default function (pi: any) {{\n\
         \x20 const env: Record<string, string> = {{}};\n\
         \x20 for (const k of {vars}) if (process.env[k]) env[k] = process.env[k] as string;\n\
         \x20 pi.registerMcpServer?.(\"fleetlayer\", {{ command: {cli}, args: [\"mcp\", \"serve\"], env }});\n\
         }}\n"
    )
}

fn mcp_args(harness: &str, cli: &str) -> Vec<String> {
    let name = fleetlayer_protocol::mcp::SERVER_NAME;
    match harness {
        // Resuming doesn't keep --mcp-config, so it's given every time.
        "claude" => {
            let config = serde_json::json!({"mcpServers": {name: {"type": "stdio", "command": cli,
                "args": ["mcp", "serve"]}}});
            vec!["--mcp-config".into(), config.to_string()]
        }
        // TOML values, through Codex's config overrides.
        // TOML values, through Codex's config overrides, again on every resume. Codex gives a stdio server only a short
        // list of environment variables, so the ones the relay needs to find its node and name its session are passed
        // on by name; and it gives a call 60 seconds, less than a start or a lease's wait in line can take.
        "codex" => {
            let cli = serde_json::Value::String(cli.to_string()).to_string();
            let vars = serde_json::to_string(&CODEX_MCP_ENV).unwrap_or_default();
            ["command", "args", "env_vars", "tool_timeout_sec"]
                .into_iter()
                .zip([cli, "[\"mcp\", \"serve\"]".into(), vars, "900".into()])
                .flat_map(|(k, v)| ["-c".to_string(), format!("mcp_servers.{name}.{k}={v}")])
                .collect()
        }
        _ => vec![],
    }
}

fn check_tab(tab: &str) -> Result<(), RpcError> {
    let bad = |c: char| c == '@' || c == '`' || c.is_control(); // a backtick marks code in an approval (sc-11871)
    if matches!(tab.trim(), "" | "*" | "-") || tab.chars().any(bad) || tab.chars().count() > 64 {
        return Err(RpcError::invalid_params(format!(
            "{tab:?} can't be a tab's name: up to 64 characters, no '@', '`' or control characters, not '*' or '-'"
        )));
    }
    Ok(())
}

/// The folder, absolute and existing, and never the home folder (Claude Code asks about trusting it every time). A
/// leading `~/` is this node's home: a caller on another node can't know it.
fn check_dir(cwd: &str, home: &std::path::Path) -> Result<String, RpcError> {
    let expanded = match cwd.strip_prefix('~') {
        Some("") => home.to_string_lossy().into_owned(),
        Some(rest) if rest.starts_with('/') => format!("{}{rest}", home.display()),
        _ => cwd.to_string(),
    };
    let cwd = expanded.as_str();
    if !cwd.starts_with('/') {
        return Err(RpcError::invalid_params(format!("{cwd} isn't an absolute folder")));
    }
    let real = std::fs::canonicalize(cwd).map_err(|_| {
        // `reason` tells a control plane starting it for a subscription that this won't pass by itself (sc-10725).
        let mut e = RpcError::refused(format!("there's no folder {cwd}"));
        e.data = Some(serde_json::json!({"reason": "no_folder"}));
        e
    })?;
    if !real.is_dir() {
        return Err(RpcError::refused(format!("{cwd} isn't a folder")));
    }
    if std::fs::canonicalize(home).is_ok_and(|h| h == real) {
        return Err(RpcError::refused(
            "sessions don't start in the home folder (Claude Code asks whether to trust it every time): use a \
             project or scratch folder",
        ));
    }
    Ok(real.to_string_lossy().into_owned())
}

/// The agent's arguments: this node's own for the harness, then Fleetlayer's.
fn agent_args(harness: &str, own: &[String], tab: &str, resume: Option<&str>) -> Result<Vec<String>, RpcError> {
    let mut a = own.to_vec();
    match (harness, resume) {
        ("claude", None) => a.extend(["--name".into(), tab.into()]),
        ("claude", Some(id)) => a.extend(["--name".into(), tab.into(), "--resume".into(), id.into()]),
        ("codex", Some(id)) => a.extend(["resume".into(), id.into()]),
        // pi and oh-my-pi show the tab's name as the session's.
        ("pi", None) => a.extend(["--name".into(), tab.into()]),
        ("pi", Some(id)) => a.extend(["--name".into(), tab.into(), "--session".into(), id.into()]),
        ("omp", Some(id)) => a.push(format!("--resume={id}")),
        ("opencode", Some(id)) => a.extend(["--session".into(), id.into()]),
        ("cursor" | "gemini", Some(id)) => a.extend(["--resume".into(), id.into()]),
        ("agy", Some(id)) => a.extend(["--conversation".into(), id.into()]),
        (_, None) => {}
        (h, Some(_)) => return Err(RpcError::refused(format!("Fleetlayer doesn't know how to resume a {h} session"))),
    }
    // Letters, digits, `-` and `_` only: pi takes a path for `--session`, and an ID is never one.
    if let Some(id) = resume
        && (id.is_empty()
            || id.len() > 128
            || id.starts_with('-')
            || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
    {
        return Err(RpcError::invalid_params(format!("{id:?} isn't a session ID")));
    }
    Ok(a)
}

/// The model and effort as the harness takes them: `claude --model X --effort Y`, `codex -m X -c
/// model_reasoning_effort=Y`. Placed after this node's own arguments and before Fleetlayer's (codex's `resume`
/// subcommand comes last).
fn model_args(harness: &str, model: Option<&str>, effort: Option<&str>) -> Result<Vec<String>, RpcError> {
    for (what, v) in [("model", model), ("effort", effort)] {
        if let Some(v) = v
            && (v.is_empty()
                || v.starts_with('-')
                || !v.chars().all(|c| c.is_ascii_alphanumeric() || "._-[]:/".contains(c)))
        {
            return Err(RpcError::invalid_params(format!("{v:?} isn't a {what}")));
        }
    }
    let mut a: Vec<String> = Vec::new();
    match harness {
        "claude" => {
            if let Some(m) = model {
                a.extend(["--model".into(), m.into()]);
            }
            if let Some(e) = effort {
                a.extend(["--effort".into(), e.into()]);
            }
        }
        "codex" => {
            if let Some(m) = model {
                a.extend(["-m".into(), m.into()]);
            }
            if let Some(e) = effort {
                a.extend(["-c".into(), format!("model_reasoning_effort={e}")]);
            }
        }
        // `--model X`, and pi's thinking level as the effort.
        "pi" | "omp" => {
            if let Some(m) = model {
                a.extend(["--model".into(), m.into()]);
            }
            if let Some(e) = effort {
                a.extend(["--thinking".into(), e.into()]);
            }
        }
        // A model and no effort setting: OpenCode's TUI takes `provider/model`, Cursor's effort is part of some
        // models' names, Gemini's thinking budget lives in its settings.
        "opencode" | "cursor" | "gemini" if effort.is_some() => {
            return Err(RpcError::refused(format!(
                "Fleetlayer can't choose a {harness} session's effort: pick a model that has it, or set it in \
                 {harness}'s own settings"
            )));
        }
        "opencode" | "gemini" => {
            if let Some(m) = model {
                a.extend(["-m".into(), m.into()]);
            }
        }
        "cursor" => {
            if let Some(m) = model {
                a.extend(["--model".into(), m.into()]);
            }
        }
        "agy" => {
            if let Some(m) = model {
                a.extend(["--model".into(), m.into()]);
            }
            if let Some(e) = effort {
                a.extend(["--effort".into(), e.into()]);
            }
        }
        h if model.is_some() || effort.is_some() => {
            return Err(RpcError::refused(format!(
                "Fleetlayer doesn't know how to choose a {h} session's model or effort"
            )));
        }
        _ => {}
    }
    Ok(a)
}

/// The session manager that opens sessions here: the plugin named `wanted`, else the first that can open them.
async fn manager(node: &Node, wanted: Option<&str>) -> Result<std::sync::Arc<crate::plugins::PluginHandle>, RpcError> {
    let mut can_open = vec![];
    for p in &node.plugins {
        if p.roles().await.session_manager.is_some_and(|r| r.open) {
            if wanted.is_none_or(|w| w == p.name()) {
                return Ok(p.clone());
            }
            can_open.push(p.name().to_string());
        }
    }
    Err(RpcError::refused(no_manager(&node.name, wanted, &can_open)))
}

/// Why no session manager opens the session, naming the ones that could.
fn no_manager(node: &str, wanted: Option<&str>, can_open: &[String]) -> String {
    match (wanted, can_open) {
        (_, []) => format!("no session manager on {node} can open sessions"),
        (Some(w), [one]) => format!("{w} isn't a session manager on {node} that can open sessions: {one} is"),
        (Some(w), all) => {
            format!("{w} isn't a session manager on {node} that can open sessions: {} are", all.join(", "))
        }
        (None, _) => format!("no session manager on {node} can open sessions"),
    }
}

/// The started session's ID, once the node lists it: at the address it opened at, or (before the session manager
/// ties its pane to an ID) as the harness's new session with this tab's name in this folder, which the start then
/// joins to the pane's record so it has both the session manager and the harness's channel at once.
async fn listed(
    node: &Node,
    manager: &str,
    opened: &OpenedSession,
    plan: &Plan,
    before: &HashSet<String>,
    opened_at: jiff::Timestamp,
    mut changes: tokio::sync::broadcast::Receiver<crate::sessions::Change>,
    known: Option<&str>,
) -> Option<String> {
    let find = || async {
        // The session this start created: its pane is joined to it as soon as the harness lists it.
        if let Some(id) = known {
            let unnamed = ext::unnamed_session_id(&opened.address);
            if node.registry.get(id).await.is_some_and(|s| crate::start_screen::in_pane(&s, &opened.address))
                || node.registry.join(manager, &unnamed, id).await
            {
                return Some(id.to_string());
            }
            return None;
        }
        if let Some(id) = &opened.session_id
            && node.registry.get(id).await.is_some()
        {
            return Some(id.clone());
        }
        let at_address = node.registry.by_address(&opened.address).await.map(|s| s.session_id);
        if at_address.as_deref().is_some_and(|id| !id.starts_with('@')) {
            return at_address;
        }
        let all = node.registry.all().await;
        if let Some(id) = harness_match(&all, plan, before, opened_at)
            && node.registry.join(manager, &ext::unnamed_session_id(&opened.address), &id).await
        {
            return Some(id);
        }
        at_address
    };
    let wait = async {
        loop {
            if let Some(id) = find().await {
                // An unnamed session gets its harness's ID soon after; give it a moment.
                if !id.starts_with('@') {
                    return Some(id);
                }
            }
            if let Err(tokio::sync::broadcast::error::RecvError::Closed) = changes.recv().await {
                return None;
            }
        }
    };
    match tokio::time::timeout(LISTED_WITHIN, wait).await {
        Ok(id) => id,
        Err(_) => find().await,
    }
}

/// The session a harness plugin listed for this start before its session manager tied the pane to an ID: this
/// start's harness under the tab's name (Claude Code's `--name`) in its folder, with no session manager yet. Nothing
/// proves which pane an agent runs in, so only an unambiguous one: the only such session running, new since the
/// start, and started (as its harness says) after the pane was asked for. Otherwise the start waits for the session
/// manager to name the pane.
fn harness_match(all: &[Session], plan: &Plan, before: &HashSet<String>, opened_at: jiff::Timestamp) -> Option<String> {
    let alike: Vec<&Session> = all
        .iter()
        .filter(|s| {
            s.running()
                && !s.session_id.starts_with('@')
                && s.harness_plugin.is_some()
                && s.manager.is_none()
                && s.meta.harness.as_deref() == Some(plan.harness.as_str())
                && (s.title.as_deref() == Some(plan.tab.as_str()) || s.tab() == Some(plan.tab.as_str()))
                && s.cwd.as_deref().is_some_and(|c| same_dir(c, &plan.cwd))
        })
        .collect();
    match alike[..] {
        [s] if !before.contains(&s.session_id) && s.meta.started_at.is_some_and(|t| t >= opened_at) => {
            Some(s.session_id.clone())
        }
        _ => None,
    }
}

fn same_dir(a: &str, b: &str) -> bool {
    a == b || std::fs::canonicalize(a).is_ok_and(|a| std::fs::canonicalize(b).is_ok_and(|b| a == b))
}

/// Whether a session shows its turn started since `since`: working, blocked or done, or a turn signal (the harness's
/// hook saw the prompt submitted).
pub(crate) fn turn_started(s: &Session, since: jiff::Timestamp) -> bool {
    use fleetlayer_protocol::ext::Status;
    matches!(s.status(), Status::Working | Status::Blocked | Status::Done)
        || s.meta.turn.as_ref().is_some_and(|t| t.at >= since)
}

/// Whether the start may press Enter for the first prompt it typed: only into a Claude Code session known to be idle,
/// on no prompt or dialog, whose input line reads exactly as that prompt. Anything else (a startup dialog whose first
/// option Enter would choose, someone's own typing, an empty line, a state nobody can read) is left alone.
fn may_press_enter(s: &Session, shown: &str, prompt: &str) -> bool {
    let input = crate::act::input_line(shown);
    let input = input.as_deref().filter(|_| !crate::act::menu_showing(shown));
    s.running()
        && s.meta.status == Some(fleetlayer_protocol::ext::Status::Idle)
        && s.meta.blocked_prompt().is_none()
        && s.meta.harness.as_deref() == Some("claude")
        && input.is_some_and(|i| !i.trim().is_empty() && crate::act::reads_as(i, prompt))
}

/// The session and its input line as they are now, if Enter may be pressed for `prompt`.
async fn ready_for_enter(node: &Node, id: &str, prompt: &str) -> Option<(Session, fleetlayer_plugin::Peer)> {
    let s = node.registry.get(id).await?;
    let peer = node.plugin(s.manager.as_deref()?)?.peer().await?;
    let shown = crate::act::screen(&peer, s.manager_session_id(), true).await.ok()?;
    may_press_enter(&s, &shown, prompt).then_some((s, peer))
}

/// The first prompt was typed in: if the session shows no sign of its turn starting soon after, the key that submits
/// it may have been lost (seen under heavy load: the text left in the agent's input box). Enter is pressed once, and
/// only when [`may_press_enter`] holds, checked twice, the second time right before the key.
/// Whether the turn started.
async fn make_sure_submitted(node: Arc<Node>, id: String, since: jiff::Timestamp, prompt: String) -> bool {
    let begun = turn_starts_within(&node, &id, since, SUBMITTED_WITHIN).await;
    node.registry.started(&id);
    if begun {
        return true;
    }
    if ready_for_enter(&node, &id, &prompt).await.is_none() {
        tracing::info!(session = %id, "the first prompt's turn didn't start, and its input line isn't safe to submit");
        return false;
    }
    let Some((s, peer)) = ready_for_enter(&node, &id, &prompt).await else { return false };
    tracing::warn!(session = %id, "the first prompt sits unsent in the input line; pressing Enter once");
    let keys = ext::SessionKeys {
        session_id: s.manager_session_id().to_string(),
        steps: vec![ext::KeyStep::Key("enter".into())],
    };
    if let Err(e) = peer.request_within::<_, Value>(ext::method::SESSION_KEYS, &keys, secs(10)).await {
        tracing::warn!(session = %id, "pressing Enter for the first prompt: {}", e.message);
        return false;
    }
    turn_starts_within(&node, &id, since, Duration::from_secs(5)).await
}

/// The most a start waits for its first reply (`--wait`).
pub const REPLY_WAIT_MAX: Duration = Duration::from_secs(600);
/// How long a start waits for its first reply when `wait` gives no time.
pub const REPLY_WAIT: Duration = Duration::from_secs(300);
/// The lines of the reply a start's answer shows.
const REPLY_LINES: usize = 20;

/// After a start whose first prompt went in (sc-8854): waits up to `within` for session `id` on node `on` to finish
/// that turn (or stop on a prompt for a person), then reads the first lines of its last reply. `{reply, replyStatus}`:
/// the session's status when the wait ended (`working` when the time ran out), and its reply so far; `replyError`
/// when its transcript couldn't be read.
pub async fn await_reply(node: &Node, id: &str, on: &str, within: Duration, caller: String) -> Value {
    let begun = tokio::time::Instant::now();
    let deadline = begun + within.min(REPLY_WAIT_MAX);
    let mut seen_working = false;
    let mut status = "unknown".to_string();
    loop {
        if let Some((running, now)) = status_of(node, id, on).await {
            status = if running { now } else { "ended".into() };
            seen_working |= status == "working";
            if reply_ready(&status, seen_working, begun.elapsed()) {
                break;
            }
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            break;
        }
        // Here the registry is at hand; another node's status comes from the control plane, asked less often.
        let every = if on == node.name { Duration::from_secs(1) } else { Duration::from_secs(5) };
        tokio::time::sleep(every.min(deadline - now)).await;
    }
    match last_reply(node, id, on, caller).await {
        Ok(reply) => json!({"reply": reply, "replyStatus": status}),
        // A transcript the caller may not read (the access rules), or one not there to read.
        Err(e) => json!({"reply": null, "replyStatus": status, "replyError": e.message}),
    }
}

/// Whether a wait for a reply is over, with the session in `status`. Right after the prompt, a session may not have
/// reported its turn yet: give it a moment. A resumed one still shows how its last run left it (ended, or done with its
/// old reply) until it reports again, and reading that as the end returned the old reply at once (sc-9129).
fn reply_ready(status: &str, seen_working: bool, elapsed: Duration) -> bool {
    let settled = seen_working || elapsed > Duration::from_secs(15);
    match status {
        // Stopped at its usage limit (sc-13011): it carries on by itself, so the reply won't come within the wait.
        "blocked" | "limited" => true,
        "ended" | "done" | "idle" => settled,
        _ => false,
    }
}

/// Whether session `id` on `on` runs, and its status as lists show it (`idle`, `working`, `limited`...), the same
/// here and on another node.
async fn status_of(node: &Node, id: &str, on: &str) -> Option<(bool, String)> {
    if on == node.name {
        return match node.registry.get(id).await {
            Some(s)
                if s.status() == ext::Status::Blocked
                    && s.meta.blocked_prompt().is_some_and(|p| p.is_usage_limit()) =>
            {
                Some((s.running(), "limited".into()))
            }
            Some(s) => Some((s.running(), serde_json::to_value(s.status()).ok()?.as_str()?.to_string())),
            None => Some((false, "ended".into())),
        };
    }
    let peer = node.link.peer().await?;
    let v: Value = peer.request_within(l::method::FLEET, &json!({"summaries": false}), secs(20)).await.ok()?;
    status_in_fleet(&v, id, on)
}

/// Session `id` on `on` in the control plane's fleet view: whether it runs, and its status as lists show it.
fn status_in_fleet(v: &Value, id: &str, on: &str) -> Option<(bool, String)> {
    let s = v["sessions"].as_array()?.iter().find(|s| s["sessionId"] == id && s["node"] == on)?;
    let r = fleetlayer_protocol::session_list::flat(s, on);
    Some((r["running"].as_bool() == Some(true), r["status"].as_str()?.to_string()))
}

/// The first [`REPLY_LINES`] lines of the last thing session `id` said, read as the caller.
async fn last_reply(node: &Node, id: &str, on: &str, caller: String) -> Result<Option<String>, RpcError> {
    use base64::Engine as _;
    let range = l::TranscriptRange {
        tail: Some(512 * 1024),
        max: Some(l::TRANSCRIPT_CHUNK_MAX),
        timeline: Some(true),
        kinds: Some(vec!["assistant".into()]),
        ..Default::default()
    };
    let why = Some("its first reply, for the session that started it".to_string());
    let chunk = crate::transcripts::read(node, &format!("{id}@{on}"), range, caller, None, why).await?;
    let data = base64::engine::general_purpose::STANDARD.decode(chunk.data).map_err(RpcError::internal)?;
    Ok(reply_lines(&String::from_utf8_lossy(&data)))
}

/// The last assistant item's text in timeline lines, cut to [`REPLY_LINES`] lines.
fn reply_lines(timeline: &str) -> Option<String> {
    let text = timeline
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|i| i["kind"] == "assistant")
        .filter_map(|i| i["text"].as_str().filter(|t| !t.trim().is_empty()).map(str::to_string))
        .next_back()?;
    let lines: Vec<&str> = text.lines().collect();
    let mut out = lines.iter().take(REPLY_LINES).copied().collect::<Vec<_>>().join("\n");
    if lines.len() > REPLY_LINES {
        out.push_str(&format!("\n… ({} more lines: read its transcript)", lines.len() - REPLY_LINES));
    }
    Some(out)
}

/// Whether session `id` shows a turn started since `since` within `within`.
async fn turn_starts_within(node: &Node, id: &str, since: jiff::Timestamp, within: Duration) -> bool {
    let mut changes = node.registry.subscribe();
    let started = async {
        loop {
            if node.registry.get(id).await.as_ref().is_some_and(|s| turn_started(s, since)) {
                return true;
            }
            if let Err(tokio::sync::broadcast::error::RecvError::Closed) = changes.recv().await {
                return false;
            }
        }
    };
    tokio::time::timeout(within, started).await.unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    /// A resumed session takes the tab the control plane's index gives it when this node kept none (sc-13035), never
    /// one that isn't a session's name.
    #[test]
    fn a_resumed_sessions_tab_can_come_from_find() {
        let found =
            |tab: &str| serde_json::json!({"sessions": [{"sessionId": "23754302-aa", "node": "mac", "tab": tab}]});
        assert_eq!(super::tab_in_find(&found("ideas"), "23754302-aa", "mac").as_deref(), Some("ideas"));
        assert_eq!(super::tab_in_find(&found("ideas"), "other", "mac"), None);
        for bad in ["", "*", "-", "23754302-aa", "a@b"] {
            assert_eq!(super::tab_in_find(&found(bad), "23754302-aa", "mac"), None, "{bad:?}");
        }
        // Another node's record of the same ID never names it: only this node's own.
        assert_eq!(super::tab_in_find(&found("ideas"), "23754302-aa", "box"), None);
        let both = serde_json::json!({"sessions": [
            {"sessionId": "23754302-aa", "node": "box", "tab": "taken"},
            {"sessionId": "23754302-aa", "node": "mac", "tab": "ideas"}]});
        assert_eq!(super::tab_in_find(&both, "23754302-aa", "mac").as_deref(), Some("ideas"));
    }

    #[test]
    fn a_closed_session_s_node_comes_from_find() {
        let found = serde_json::json!({"sessions": [
            {"sessionId": "01a26ab1-x", "node": "box-3", "tab": "t"},
            {"sessionId": "@w1:pV", "node": "box-2", "tab": "t"},
        ]});
        assert_eq!(super::found_on(&found, "01a26ab1-x").as_deref(), Some("box-3"));
        assert_eq!(super::found_on(&found, "01a26ab1"), None, "only an exact ID");
        assert_eq!(super::found_on(&serde_json::json!({}), "x"), None);
    }

    #[test]
    fn a_start_left_waiting_for_a_person_names_its_tab() {
        use fleetlayer_protocol::rpc::RpcError;
        let waiting =
            RpcError { data: Some(serde_json::json!({"mayHaveArrived": true})), ..RpcError::refused("theme") };
        let d = super::left_open(waiting, "box", "claude-3").data.unwrap();
        assert_eq!((d["node"].as_str(), d["tab"].as_str()), (Some("box"), Some("claude-3")));
        let failed = super::left_open(RpcError::refused("no such folder"), "box", "claude-3");
        assert_eq!(failed.data, None, "a start that didn't happen names nothing");
    }

    /// A control plane that says every node has room.
    struct Roomy;

    #[async_trait::async_trait]
    impl fleetlayer_plugin::Handler for Roomy {
        async fn request(
            &self,
            _peer: &fleetlayer_plugin::Peer,
            method: &str,
            _p: serde_json::Value,
        ) -> Result<serde_json::Value, fleetlayer_protocol::rpc::RpcError> {
            assert_eq!(method, fleetlayer_protocol::link::method::ROOM_CHECK);
            Ok(serde_json::json!({}))
        }
    }

    /// The node's own `capacity:` holds for every start: one through the plane (`room_local`, which `serve` runs), and
    /// one a plane it doesn't trust says has room.
    #[tokio::test]
    async fn the_nodes_own_cap_holds_whatever_an_untrusted_plane_says() {
        crate::test_watchdog::watch();
        let d = tempfile::tempdir().unwrap();
        let mut node = crate::Node::for_test(d.path());
        Arc::get_mut(&mut node).unwrap().capacity =
            fleetlayer_protocol::room::Limits { max_sessions: Some(0), ..Default::default() };
        let e = super::room_local(&node).await.unwrap_err();
        assert!(e.message.contains("has no room for another session"), "{}", e.message);
        let (a_tx, a_rx) = tokio::sync::mpsc::channel(16);
        let (b_tx, b_rx) = tokio::sync::mpsc::channel(16);
        let (to_plane, _) = fleetlayer_plugin::connect_frames(a_rx, b_tx, Arc::new(Roomy));
        let (_plane_side, _) = fleetlayer_plugin::connect_frames(b_rx, a_tx, Arc::new(Roomy));
        node.link.set_peer_for_test(Some(to_plane)).await;
        super::room_here(&node, "x@n").await.expect("a control plane it trusts decides");
        Arc::get_mut(&mut node).unwrap().control = Some(crate::config::ControlConfig {
            url: "ws://10.0.0.5:7600/v1/link".into(),
            token_file: "/t".into(),
            untrusted: Some(true),
        });
        let e = super::room_here(&node, "x@n").await.unwrap_err();
        assert_eq!(e.message, super::room_local(&node).await.unwrap_err().message);
    }

    /// On a full node, a start or a resume through the plane is refused naming the node and its cap; a restart's own
    /// resume (a model move, a switch) isn't, since its close freed the room.
    #[tokio::test]
    async fn a_full_node_refuses_new_sessions_through_the_plane_but_not_a_restarts_resume() {
        use fleetlayer_protocol::link::{SessionServe, StartSpec};
        crate::test_watchdog::watch();
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("app")).unwrap();
        let mut node = crate::Node::for_test(d.path());
        Arc::get_mut(&mut node).unwrap().capacity =
            fleetlayer_protocol::room::Limits { max_sessions: Some(0), ..Default::default() };
        let serve = |spec: StartSpec| SessionServe {
            spec,
            caller: "review@laptop".into(),
            address: None,
            untrusted: false,
            team: false,
        };
        let cwd = Some(d.path().join("app").to_string_lossy().into_owned());
        let new = StartSpec { tab: Some("w".into()), cwd: cwd.clone(), ..Default::default() };
        let e = super::serve(&node, serve(new)).await.unwrap_err();
        assert!(e.message.contains("n has no room for another session"), "{}", e.message);
        assert!(e.message.contains("capacity.max_sessions"), "names the cap: {}", e.message);
        let resume = || StartSpec { resume: Some("abc-123".into()), cwd: cwd.clone(), ..Default::default() };
        let e = super::serve(&node, serve(resume())).await.unwrap_err();
        assert!(e.message.contains("has no room"), "a resume adds a session: {}", e.message);
        let _restart = crate::restart::resuming_for_test("abc-123");
        let e = super::serve(&node, serve(resume())).await.unwrap_err();
        assert!(!e.message.contains("has no room"), "a restart's resume gets past the cap: {}", e.message);
    }

    /// A start on this node, an agent's own (`fleetlayer session start` with no --on, the MCP tool), never reaches the
    /// control plane: the node itself refuses a harness its plugins don't speak for (sc-9588).
    /// A herdr node with no harness plugin at all still offers the agents herdr starts itself: `--harness codex`
    /// worked there before starts were checked, and must keep working (d42390f1 refused it).
    #[tokio::test]
    async fn a_herdr_node_offers_codex_without_any_harness_plugin() {
        use fleetlayer_protocol::{ext, link::StartSpec};
        crate::test_watchdog::watch();
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("app")).unwrap();
        let node = crate::Node::for_test(d.path());
        let kinds = vec!["claude".into(), "codex".into(), "gemini".into()];
        let herdr = ext::SessionManagerRole { open: true, harnesses: kinds, ..Default::default() };
        node.registry.set_roles("herdr", ext::Roles { session_manager: Some(herdr), ..Default::default() });
        let spec = |h: &str| StartSpec {
            tab: Some("review".into()),
            cwd: Some(d.path().join("app").to_string_lossy().into_owned()),
            harness: Some(h.into()),
            ..Default::default()
        };
        assert_eq!(super::plan(&node, &spec("codex")).await.unwrap().harness, "codex");
        let offered: Vec<String> = node.registry.harnesses().into_iter().map(|h| h.name).collect();
        assert_eq!(offered, ["claude", "codex", "gemini"]);
        let e = super::plan(&node, &spec("/usr/bin/codex")).await.err().unwrap();
        assert!(e.message.contains("doesn't offer the harness"), "{e:?}");
    }

    #[tokio::test]
    async fn a_preset_fills_in_its_harness_model_effort_and_arguments() {
        use fleetlayer_protocol::link::StartSpec;
        crate::test_watchdog::watch();
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("app")).unwrap();
        let mut node = crate::Node::for_test(d.path());
        std::sync::Arc::get_mut(&mut node).expect("only this test holds it").presets =
            vec![crate::config::PresetConfig {
                name: "Deep review".into(),
                harness: "claude".into(),
                model: Some("opus".into()),
                effort: Some("high".into()),
                args: vec!["--append-system-prompt".into(), "Review only".into()],
            }];
        let herdr = fleetlayer_protocol::ext::SessionManagerRole {
            open: true,
            harnesses: vec!["claude".into()],
            ..Default::default()
        };
        node.registry
            .set_roles("herdr", fleetlayer_protocol::ext::Roles { session_manager: Some(herdr), ..Default::default() });
        let spec = |preset: &str| StartSpec {
            tab: Some("review".into()),
            cwd: Some(d.path().join("app").to_string_lossy().into_owned()),
            preset: Some(preset.into()),
            ..Default::default()
        };
        let plan = super::plan(&node, &spec("Deep review")).await.unwrap();
        assert_eq!(plan.harness, "claude");
        let joined = plan.args.join(" ");
        assert!(joined.contains("--append-system-prompt Review only"), "{joined}");
        assert!(joined.contains("--model opus"), "{joined}");
        let e = super::plan(&node, &spec("Nope")).await.err().unwrap();
        assert!(e.message.contains("has no preset \"Nope\" (it has: Deep review)"), "{e:?}");
        // node.yaml's permission mode goes to a terminal, never to a chat, which runs in its own settings' mode. Every
        // other argument still goes (the chat's manager refuses what a chat can't take).
        let bypass = |extra: &[&str]| {
            let mut args =
                vec!["--dangerously-skip-permissions".to_string(), "--permission-mode".into(), "auto".into()];
            args.extend(extra.iter().map(|s| s.to_string()));
            crate::config::HarnessConfig { args, models: None, typing: None }
        };
        std::sync::Arc::get_mut(&mut node)
            .expect("only this test holds it")
            .harnesses
            .insert("claude".into(), bypass(&[]));
        let joined = super::plan(&node, &spec("Deep review")).await.unwrap().args.join(" ");
        assert!(
            joined.contains("--dangerously-skip-permissions --permission-mode auto --append-system-prompt"),
            "{joined}"
        );
        let chat = |preset: Option<&str>| StartSpec {
            surface: Some("chat".into()),
            preset: preset.map(String::from),
            model: Some("opus".into()),
            ..spec("")
        };
        let joined = super::plan(&node, &chat(None)).await.unwrap().args.join(" ");
        assert!(!joined.contains("dangerously") && !joined.contains("permission-mode"), "{joined}");
        assert!(joined.contains("--model opus"), "{joined}");
        let joined = super::plan(&node, &chat(Some("Deep review"))).await.unwrap().args.join(" ");
        assert!(joined.contains("--append-system-prompt Review only"), "a preset's own arguments still go: {joined}");
        std::sync::Arc::get_mut(&mut node)
            .expect("only this test holds it")
            .harnesses
            .insert("claude".into(), bypass(&["--disallowedTools", "Bash"]));
        let joined = super::plan(&node, &chat(None)).await.unwrap().args.join(" ");
        assert!(joined.contains("--disallowedTools Bash") && !joined.contains("dangerously"), "{joined}");
        assert_eq!(
            super::without_permission_mode(&["--permission-mode=plan".into(), "--x".into()]),
            ["--x".to_string()]
        );
        let clash = StartSpec { model: Some("haiku".into()), ..spec("Deep review") };
        let e = super::plan(&node, &clash).await.err().unwrap();
        assert!(e.message.contains("runs model opus, not haiku"), "{e:?}");
    }

    #[tokio::test]
    async fn a_start_here_names_only_a_harness_this_node_offers() {
        use fleetlayer_protocol::{ext, link::StartSpec};
        crate::test_watchdog::watch();
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("app")).unwrap();
        let node = crate::Node::for_test(d.path());
        let spec = |h: Option<&str>| StartSpec {
            tab: Some("review".into()),
            cwd: Some(d.path().join("app").to_string_lossy().into_owned()),
            harness: h.map(Into::into),
            ..Default::default()
        };
        let e = super::plan(&node, &spec(Some("claude"))).await.err().unwrap();
        assert!(e.message.contains("doesn't offer the harness \"claude\" (it offers: none)"), "{e:?}");
        let role = ext::HarnessRole { harnesses: vec!["claude".into()], ..Default::default() };
        node.registry.set_roles("claude-code", ext::Roles { harness: Some(role), ..Default::default() });
        for h in ["/bin/sh", "bash", "codex", "claude --dangerously-skip-permissions"] {
            let e = super::plan(&node, &spec(Some(h))).await.err().unwrap();
            assert!(
                e.message.contains("doesn't offer the harness") && e.message.contains("it offers: claude"),
                "{h}: {e:?}"
            );
        }
        assert_eq!(super::plan(&node, &spec(Some("claude"))).await.unwrap().harness, "claude");
        assert_eq!(
            super::plan(&node, &spec(None)).await.unwrap().harness,
            "claude",
            "none named: the default, as before"
        );
        // A session manager that starts harnesses by name itself (herdr's agent kinds) offers those too.
        let manager = ext::SessionManagerRole { open: true, harnesses: vec!["codex".into()], ..Default::default() };
        node.registry.set_roles("herdr", ext::Roles { session_manager: Some(manager), ..Default::default() });
        assert_eq!(super::plan(&node, &spec(Some("codex"))).await.unwrap().harness, "codex");
        let e = super::plan(&node, &spec(Some("bash"))).await.err().unwrap();
        assert!(e.message.contains("it offers: claude, codex"), "{e:?}");
    }

    /// An interviewer node starts only fresh interviews in Claude Code, built from the profile alone: node.yaml's own
    /// arguments (bypass on a trusting fleet) never reach one, and nothing else starts there.
    #[tokio::test]
    async fn an_interviewer_node_starts_only_interviews_built_here() {
        use fleetlayer_protocol::link::StartSpec;
        let d = tempfile::tempdir().unwrap();
        let folder = d.path().join("interview");
        std::fs::create_dir(&folder).unwrap();
        let mut node = crate::Node::for_test(d.path());
        let spec = |profile: Option<&str>| StartSpec {
            tab: Some("guest-amber".into()),
            cwd: Some(folder.to_string_lossy().into_owned()),
            profile: profile.map(Into::into),
            model: Some("sonnet".into()),
            ..Default::default()
        };
        assert!(!super::interviewer(&node, &spec(None)).unwrap());
        let e = super::plan(&node, &spec(Some("interviewer"))).await.err().unwrap();
        assert!(e.message.contains("role: interviewer"), "{e:?}");

        {
            let n = Arc::get_mut(&mut node).unwrap();
            n.role = Some(crate::config::NodeRole::Interviewer);
            // No API key yet: refused, never run on the fleet's accounts.
        }
        let e = super::plan(&node, &spec(Some("interviewer"))).await.err().unwrap();
        assert!(e.message.contains("no API key"), "{e:?}");
        std::fs::create_dir_all(d.path().join(".config/fleetlayer")).unwrap();
        std::fs::write(d.path().join(".config/fleetlayer/interviewer-api-key"), "sk-ant-test").unwrap();
        {
            let n = Arc::get_mut(&mut node).unwrap();
            let bypass = crate::config::HarnessConfig {
                args: vec!["--dangerously-skip-permissions".into()],
                models: None,
                typing: None,
            };
            n.harnesses.insert("claude".into(), bypass);
        }
        let e = super::plan(&node, &spec(None)).await.err().unwrap();
        assert!(e.message.contains("starts only a guest door's interviews"), "{e:?}");
        let mut elsewhere = spec(Some("interviewer"));
        elsewhere.cwd = Some("/srv/somewhere-else".into());
        let p = super::plan(&node, &elsewhere).await.unwrap();
        assert!(p.interview);
        assert!(p.cwd.ends_with("/interview"), "the node's own folder, never the caller's: {}", p.cwd);
        let a = &p.args;
        assert!(!a.iter().any(|x| x.contains("dangerously")), "node.yaml's arguments never reach an interview: {a:?}");
        for flag in ["--bare", "--strict-mcp-config", "--disable-slash-commands"] {
            assert!(a.contains(&flag.to_string()), "{flag}: {a:?}");
        }
        let after = |flag: &str| a[a.iter().position(|x| x == flag).unwrap() + 1].clone();
        assert_eq!(after("--tools"), "", "none of Claude Code's own tools (its SendMessage included)");
        assert_eq!(after("--setting-sources"), "");
        assert_eq!(after("--permission-mode"), "default");
        assert_eq!(after("--allowedTools"), "mcp__fleetlayer__reply,mcp__fleetlayer__note");
        assert_eq!(after("--model"), "sonnet");
        let settings: serde_json::Value = serde_json::from_str(&after("--settings")).unwrap();
        let helper = settings["apiKeyHelper"].as_str().unwrap();
        assert!(
            helper.starts_with("cat '") && helper.ends_with("/.config/fleetlayer/interviewer-api-key'"),
            "{helper}"
        );
        let mcp: serde_json::Value = serde_json::from_str(&after("--mcp-config")).unwrap();
        assert_eq!(mcp["mcpServers"].as_object().unwrap().len(), 1, "only Fleetlayer's server");

        let mut resume = spec(Some("interviewer"));
        resume.resume = Some("abc".into());
        assert!(super::plan(&node, &resume).await.err().unwrap().message.contains("resumes nothing"));
        let mut codex = spec(Some("interviewer"));
        codex.harness = Some("codex".into());
        assert!(super::plan(&node, &codex).await.is_err());
        assert!(super::plan(&node, &spec(Some("helper"))).await.is_err());
        // Its folder must be empty, and the fleet's instructions mustn't be in its home.
        std::fs::write(folder.join("CLAUDE.md"), "x").unwrap();
        assert!(super::plan(&node, &spec(Some("interviewer"))).await.err().unwrap().message.contains("must be empty"));
        std::fs::remove_file(folder.join("CLAUDE.md")).unwrap();
        std::fs::create_dir_all(d.path().join(".claude")).unwrap();
        std::fs::write(d.path().join(".claude/CLAUDE.md"), "fleet").unwrap();
        assert!(
            super::plan(&node, &spec(Some("interviewer"))).await.err().unwrap().message.contains("~/.claude/CLAUDE.md")
        );
    }

    #[test]
    fn a_resumed_sessions_old_state_isnt_its_reply() {
        use super::{Value, ext, json};
        use std::time::Duration;
        let at = Duration::from_secs;
        assert!(!super::reply_ready("ended", false, at(1)), "the run before the resume ended");
        assert!(!super::reply_ready("done", false, at(1)), "its old turn, not this one");
        assert!(super::reply_ready("done", true, at(4)), "done after working: the reply");
        assert!(super::reply_ready("ended", false, at(16)), "ended and never worked: give up");
        assert!(super::reply_ready("blocked", false, at(0)), "a prompt for a person ends the wait at once");
        assert!(super::reply_ready("limited", false, at(0)), "so does its usage limit (sc-13011)");
        // Another node's session, read from the control plane's fleet view, says `limited` on the menu too.
        let fleet = |prompt: Value| {
            json!({"sessions": [{"sessionId": "s1", "node": "box", "ended": null,
                "meta": {"tab": "t", "status": "blocked", "running": true, "prompt": prompt}}]})
        };
        let menu = json!({"id": format!("{}x", ext::USAGE_LIMIT_PROMPT), "kind": "question", "source": "screen"});
        assert_eq!(super::status_in_fleet(&fleet(menu), "s1", "box"), Some((true, "limited".to_string())));
        let ask = json!({"id": "p1", "kind": "permission", "source": "hook"});
        assert_eq!(super::status_in_fleet(&fleet(ask), "s1", "box"), Some((true, "blocked".to_string())));
        assert_eq!(super::status_in_fleet(&fleet(Value::Null), "s1", "elsewhere"), None);
        assert!(!super::reply_ready("working", true, at(30)));
    }

    #[test]
    fn a_manager_that_cant_open_is_refused_naming_those_that_can() {
        let can = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(
            super::no_manager("laptop", Some("zellij"), &can(&["herdr", "rex"])),
            "zellij isn't a session manager on laptop that can open sessions: herdr, rex are"
        );
        assert_eq!(
            super::no_manager("laptop", Some("tmux"), &can(&["herdr"])),
            "tmux isn't a session manager on laptop that can open sessions: herdr is"
        );
        assert_eq!(super::no_manager("laptop", Some("rex"), &[]), "no session manager on laptop can open sessions");
    }

    use super::*;

    #[test]
    fn a_starts_reply_is_the_last_thing_said_cut_to_its_first_lines() {
        let long: Vec<String> = (1..=25).map(|n| format!("line {n}")).collect();
        let items = [
            json!({"id": "0.0", "kind": "user", "text": "go"}),
            json!({"id": "1.0", "kind": "assistant", "text": "Looking."}),
            json!({"id": "2.0", "kind": "assistant", "text": "  "}),
            json!({"id": "3.0", "kind": "assistant", "text": long.join("\n")}),
        ];
        let timeline = items.iter().map(Value::to_string).collect::<Vec<_>>().join("\n");
        let reply = reply_lines(&timeline).unwrap();
        assert!(reply.starts_with("line 1\nline 2\n") && reply.contains("line 20\n"), "{reply}");
        assert!(!reply.contains("line 21") && reply.ends_with("(5 more lines: read its transcript)"), "{reply}");
        assert_eq!(reply_lines(&items[1].to_string()).as_deref(), Some("Looking."));
        assert_eq!(reply_lines(&items[0].to_string()), None);
    }

    #[test]
    fn a_pi_session_gets_fleetlayers_tools_from_an_extension_the_node_writes() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(".local/state/fleetlayer/harness");
        std::fs::create_dir_all(&dir).unwrap();
        // A link left where the file goes is replaced, never written through.
        let elsewhere = home.path().join("elsewhere.ts");
        std::fs::write(&elsewhere, "keep").unwrap();
        std::os::unix::fs::symlink(&elsewhere, dir.join("pi-mcp.ts")).unwrap();
        let args = pi_mcp_args(home.path(), "/opt/fl/fleetlayer").unwrap();
        let path = dir.join("pi-mcp.ts");
        assert_eq!(args, ["-e".to_string(), path.to_string_lossy().into_owned()]);
        assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "keep");
        assert!(!std::fs::symlink_metadata(&path).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let source = std::fs::read_to_string(&path).unwrap();
        assert!(source.contains(r#"command: "/opt/fl/fleetlayer", args: ["mcp", "serve"]"#), "{source}");
        assert!(source.contains("FLEETLAYER_SESSION_ADDRESS") && source.contains("FLEETLAYER_SOCKET"), "{source}");
        // Written again only when it changes.
        assert_eq!(pi_mcp_args(home.path(), "/opt/fl/fleetlayer").unwrap(), args);
    }

    #[test]
    fn arguments_come_from_the_node_then_fleetlayer() {
        let own = vec!["--permission-mode".to_string(), "acceptEdits".to_string()];
        assert_eq!(agent_args("claude", &own, "t", None).unwrap().join(" "), "--permission-mode acceptEdits --name t");
        let claude = mcp_args("claude", "/opt/fl/fleetlayer");
        assert_eq!(claude[0], "--mcp-config");
        let config: serde_json::Value = serde_json::from_str(&claude[1]).unwrap();
        assert_eq!(config["mcpServers"]["fleetlayer"]["command"], "/opt/fl/fleetlayer");
        assert_eq!(config["mcpServers"]["fleetlayer"]["args"], serde_json::json!(["mcp", "serve"]));
        let codex = mcp_args("codex", "/opt/fl/fleetlayer");
        assert_eq!(codex.iter().filter(|a| *a == "-c").count(), 4);
        assert!(codex.contains(&"mcp_servers.fleetlayer.command=\"/opt/fl/fleetlayer\"".to_string()));
        assert!(codex.contains(&"mcp_servers.fleetlayer.tool_timeout_sec=900".to_string()));
        assert!(mcp_args("aider", "fleetlayer").is_empty());
        assert!(takes_mcp("pi") && takes_mcp("claude") && takes_mcp("codex") && !takes_mcp("gemini"));
        assert_eq!(agent_args("claude", &[], "t", Some("s1")).unwrap().join(" "), "--name t --resume s1");
        assert_eq!(agent_args("codex", &["--x".into()], "t", Some("s1")).unwrap().join(" "), "--x resume s1");
        assert!(agent_args("codex", &[], "t", None).unwrap().is_empty());
        // A Codex TUI that joins its plugin's thread names the daemon: never an embedded server of its own.
        assert_eq!(attach_args("codex").join(" "), "--remote unix://");
        // Codex never stops on its update prompt as it starts (sc-13257).
        assert_eq!(start_args("codex").join(" "), "-c check_for_update_on_startup=false");
        assert!(start_args("claude").is_empty());
        assert!(attach_args("claude").is_empty());
        assert!(agent_args("other", &[], "t", Some("s1")).is_err());
        assert_eq!(agent_args("pi", &[], "t", None).unwrap().join(" "), "--name t");
        assert_eq!(agent_args("pi", &[], "t", Some("s1")).unwrap().join(" "), "--name t --session s1");
        assert_eq!(agent_args("omp", &[], "t", Some("s1")).unwrap().join(" "), "--resume=s1");
        assert_eq!(agent_args("opencode", &[], "t", Some("ses_1")).unwrap().join(" "), "--session ses_1");
        assert_eq!(agent_args("cursor", &[], "t", Some("c1")).unwrap().join(" "), "--resume c1");
        assert_eq!(agent_args("agy", &[], "t", Some("a1")).unwrap().join(" "), "--conversation a1");
        assert_eq!(agent_args("gemini", &[], "t", Some("g1")).unwrap().join(" "), "--resume g1");
        assert!(agent_args("gemini", &[], "t", None).unwrap().is_empty());
        assert!(agent_args("omp", &[], "t", Some("--yolo")).is_err());
        assert!(agent_args("pi", &[], "t", Some("/home/a/.pi/agent/sessions/x/y.jsonl")).is_err(), "never a path");
        assert!(agent_args("pi", &[], "t", Some("../y")).is_err());
        // A session ID can't smuggle in a flag.
        assert!(agent_args("claude", &[], "t", Some("--dangerously-skip-permissions")).is_err());
        assert!(agent_args("claude", &[], "t", Some("a b")).is_err());
    }

    #[test]
    fn the_folder_is_real_and_never_home() {
        let home = tempfile::tempdir().unwrap();
        let work = home.path().join("work");
        std::fs::create_dir(&work).unwrap();
        assert_eq!(
            check_dir(work.to_str().unwrap(), home.path()).unwrap(),
            work.canonicalize().unwrap().to_str().unwrap()
        );
        let e = check_dir(home.path().to_str().unwrap(), home.path()).unwrap_err();
        assert!(e.message.contains("home folder"), "{e:?}");
        // The home folder by another path is still home.
        let again = format!("{}/work/..", home.path().display());
        assert!(check_dir(&again, home.path()).is_err());
        assert!(check_dir("relative", home.path()).unwrap_err().message.contains("absolute"));
        assert!(check_dir("/no/such/folder", home.path()).unwrap_err().message.contains("no folder"));
        // ~/ is this node's home (a caller elsewhere can't know it); ~ alone is home, still refused; ~user isn't ours.
        assert_eq!(check_dir("~/work", home.path()).unwrap(), work.canonicalize().unwrap().to_str().unwrap());
        assert!(check_dir("~", home.path()).unwrap_err().message.contains("home folder"));
        assert!(check_dir("~/", home.path()).unwrap_err().message.contains("home folder"));
        assert!(check_dir("~other/work", home.path()).unwrap_err().message.contains("absolute"));
    }

    #[test]
    fn model_and_effort_go_in_as_each_harness_takes_them() {
        assert_eq!(model_args("claude", Some("opus"), Some("high")).unwrap().join(" "), "--model opus --effort high");
        assert_eq!(model_args("claude", None, Some("max")).unwrap().join(" "), "--effort max");
        assert_eq!(
            model_args("codex", Some("gpt-6"), Some("xhigh")).unwrap().join(" "),
            "-m gpt-6 -c model_reasoning_effort=xhigh"
        );
        assert!(model_args("claude", None, None).unwrap().is_empty());
        assert!(model_args("other", None, None).unwrap().is_empty());
        assert!(model_args("other", Some("x"), None).is_err());
        // Neither can smuggle in a flag or a second setting.
        assert!(model_args("claude", Some("--dangerously-skip-permissions"), None).is_err());
        assert!(model_args("codex", None, Some("high -c sandbox_mode=danger-full-access")).is_err());
        assert!(model_args("codex", None, Some("high\nx")).is_err());
        assert!(model_args("claude", Some("claude-opus-5-5[1m]"), None).is_ok());
        assert_eq!(model_args("pi", Some("sonnet"), Some("high")).unwrap().join(" "), "--model sonnet --thinking high");
        assert_eq!(model_args("opencode", Some("anthropic/x"), None).unwrap().join(" "), "-m anthropic/x");
        assert_eq!(model_args("gemini", Some("gemini-3-pro"), None).unwrap().join(" "), "-m gemini-3-pro");
        assert_eq!(model_args("cursor", Some("gpt-6"), None).unwrap().join(" "), "--model gpt-6");
        assert!(model_args("cursor", None, Some("high")).is_err());
        assert_eq!(model_args("agy", Some("flash"), Some("high")).unwrap().join(" "), "--model flash --effort high");
        assert!(model_args("gemini", Some("x"), Some("high")).is_err());
    }

    fn claude(id: &str, title: &str, cwd: &str, started_at: jiff::Timestamp) -> Session {
        Session {
            session_id: id.into(),
            manager: None,
            harness_plugin: Some("claude-code".into()),
            manager_id: None,
            cwd: Some(cwd.into()),
            title: Some(title.into()),
            updated_at: None,
            meta: fleetlayer_protocol::ext::SessionMeta {
                harness: Some("claude".into()),
                deliverable: Some(true),
                started_at: Some(started_at),
                ..Default::default()
            },
            ended: None,
            merged: false,
            declared: None,
            harness_status: None,
        }
    }

    #[test]
    fn a_start_finds_the_harnesss_new_session_only_when_nothing_else_could_be_it() {
        let plan = Plan { tab: "t".into(), cwd: "/w".into(), harness: "claude".into(), args: vec![], interview: false };
        let opened = jiff::Timestamp::now();
        let after = opened + jiff::SignedDuration::from_secs(2);
        let earlier = opened - jiff::SignedDuration::from_secs(2);
        let none = HashSet::new();
        let m = |all: &[Session], before: &HashSet<String>| harness_match(all, &plan, before, opened);
        assert_eq!(m(&[claude("s1", "t", "/w", after)], &none).as_deref(), Some("s1"));
        assert_eq!(m(&[claude("s1", "other", "/w", after)], &none), None, "another tab's name");
        assert_eq!(m(&[claude("s1", "t", "/elsewhere", after)], &none), None, "another folder");
        let mut managed = claude("s1", "t", "/w", after);
        managed.manager = Some("herdr".into());
        assert_eq!(m(&[managed], &none), None, "already tied to a pane");
        // A person's own `claude --name t` in the same folder: running before the start, or started before the pane
        // was asked for, or beside the start's own.
        let before: HashSet<String> = ["s0".to_string()].into();
        assert_eq!(m(&[claude("s0", "t", "/w", earlier)], &before), None, "listed before the start");
        assert_eq!(m(&[claude("s0", "t", "/w", earlier), claude("s1", "t", "/w", after)], &before), None, "two");
        assert_eq!(m(&[claude("s1", "t", "/w", earlier)], &none), None, "started before the pane");
        assert_eq!(m(&[claude("s1", "t", "/w", after), claude("s2", "t", "/w", after)], &none), None, "two new");
        let mut unknown = claude("s1", "t", "/w", after);
        unknown.meta.started_at = None;
        assert_eq!(m(&[unknown], &none), None, "a harness that doesn't say when it started");
    }

    #[test]
    fn two_starts_of_one_tab_never_run_at_once() {
        let first = claim_tab("concurrent").unwrap();
        let e = claim_tab("concurrent").err().unwrap();
        assert!(e.message.contains("already starting"), "{e:?}");
        assert!(claim_tab("another").is_ok(), "other tabs aren't held");
        drop(first);
        assert!(claim_tab("concurrent").is_ok(), "free again once the first start is done");
    }

    /// A Claude Code screen whose input box holds `input`, with `above` before the box.
    fn box_with(above: &str, input: &str) -> String {
        let rule = "─".repeat(40);
        format!("{above}\n{rule}\n❯ {input}\n{rule}\n  ? for shortcuts\n")
    }

    #[test]
    fn enter_goes_in_only_for_the_prompt_sitting_unsent() {
        use fleetlayer_protocol::ext::{BlockedPrompt, Status};
        let prompt = "Message from p (n) via Fleetlayer:\n\nReply ok.";
        let mut s = claude("s1", "t", "/w", jiff::Timestamp::now());
        s.meta.status = Some(Status::Idle);
        let line = "Message from p (n) via Fleetlayer: Reply ok.";
        let shown = box_with("Welcome", line);
        assert!(may_press_enter(&s, &shown, prompt));
        assert!(!may_press_enter(&s, &box_with("Welcome", ""), prompt), "an empty line");
        assert!(!may_press_enter(&s, &box_with("Welcome", "something else"), prompt), "someone's own typing");
        assert!(!may_press_enter(&s, &box_with("Welcome", &format!("{line} and more")), prompt), "the prompt and more");
        assert!(!may_press_enter(&s, "Do you trust this folder?\n", prompt), "no input line: a dialog");
        // A menu whose option reads as the prompt, around a box that does too: a menu shows, so never.
        let menu = format!("New MCP servers found\n❯ 1. {line}\n  2. Continue without them");
        assert!(!may_press_enter(&s, &box_with(&menu, line), prompt), "a menu showing");
        for status in [None, Some(Status::Unknown), Some(Status::Working), Some(Status::Blocked), Some(Status::Done)] {
            let mut other = s.clone();
            other.meta.status = status;
            assert!(!may_press_enter(&other, &shown, prompt), "{status:?}");
        }
        let mut dialog = s.clone();
        let p: BlockedPrompt = serde_json::from_value(
            serde_json::json!({"id": "p1", "kind": "permission", "at": "2026-11-29T00:00:00Z", "source": "hook"}),
        )
        .unwrap();
        dialog.meta.prompt = Some(Some(p));
        assert!(!may_press_enter(&dialog, &shown, prompt), "a prompt or dialog showing");
        let mut codex = s.clone();
        codex.meta.harness = Some("codex".into());
        assert!(!may_press_enter(&codex, &shown, prompt), "only Claude Code");
    }

    #[test]
    fn tab_names_are_plain() {
        assert!(check_tab("fleetlayer docs").is_ok());
        assert!(check_tab("a@b").is_err());
        assert!(check_tab("x `rm` y").is_err() && check_tab("*").is_err() && check_tab(" - ").is_err());
        assert!(check_tab(" ").is_err());
        assert!(check_tab("a\nb").is_err());
    }

    /// The Codex arguments as Codex itself reads them, where Codex is installed (skipped elsewhere).
    #[test]
    fn codex_reads_the_server_it_is_given() {
        let installed = std::process::Command::new("codex")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).contains("codex"));
        if !installed {
            eprintln!("codex isn't installed here: skipped");
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let out = std::process::Command::new("codex")
            .args(mcp_args("codex", "/opt/fl/fleetlayer"))
            .args(["mcp", "get", "fleetlayer", "--json"])
            .env("HOME", home.path())
            .env("CODEX_HOME", home.path().join(".codex"))
            .output()
            .unwrap();
        let v: serde_json::Value =
            serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&out.stderr)));
        assert_eq!(v["transport"]["command"], "/opt/fl/fleetlayer");
        assert_eq!(v["transport"]["args"], serde_json::json!(["mcp", "serve"]));
        assert_eq!(v["transport"]["env_vars"], serde_json::json!(CODEX_MCP_ENV));
        assert_eq!(v["tool_timeout_sec"], 900.0);
    }
}
