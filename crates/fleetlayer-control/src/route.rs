//! Routing: messages between sessions on different nodes, and events from webhooks and plugins to the sessions
//! subscribed to their channel (or the channel's fallback). Nothing is queued: a target that's offline is reported
//! as such, and the event is kept with its delivery results.

use std::time::Duration;

use fleetlayer_protocol::ext::{Delivered, DeliveryKind, Event, From};
use fleetlayer_protocol::link::{self as l, DeliverRequest, PublishResult, SendRequest, TargetResult};
use fleetlayer_protocol::rpc::RpcError;

use serde_json::{Value, json};

use crate::App;
use crate::db;

const DELIVER_TIMEOUT: Duration = Duration::from_secs(8);
/// How long a send waits for the target's node when the sending node doesn't say (`SendRequest::deadline_ms`).
const SEND_TIMEOUT: Duration = Duration::from_secs(12);
/// Kept back at each hop for the answer's way back.
const HOP_MARGIN: Duration = Duration::from_secs(1);
const MAX_BODY_IN_TEXT: usize = 4000;

/// Split `<name>@<node>`.
pub fn split_target(target: &str) -> Option<(&str, &str)> {
    let (name, node) = target.rsplit_once('@')?;
    (!name.is_empty() && !node.is_empty()).then_some((name, node))
}

/// A running session's tab and node from a stored session.
fn running_tab(node: &str, s: &serde_json::Value) -> Option<(String, String)> {
    let running = s["ended"].is_null() && s["meta"]["running"].as_bool().unwrap_or(true);
    let tab = s["meta"]["tab"].as_str()?;
    running.then(|| (tab.to_string(), node.to_string()))
}

/// The one session on a linked node (other than the sender's, which looked already) whose tab is `name`, as
/// `<tab>@<node>`. Several answer `refused` with the candidates; none answer `no such`, with up to three running tabs
/// containing the name. Only names the sender may read are ever shown.
pub async fn resolve_anywhere(
    app: &App,
    tenant: &str,
    from: &str,
    from_node: &str,
    name: &str,
) -> Result<String, RpcError> {
    let mut running = vec![];
    for (node, data) in crate::db::sessions(&app.db, tenant).await.map_err(RpcError::internal)? {
        if node == from_node || app.links.peer(tenant, &node).await.is_none() {
            continue;
        }
        if let Some(t) = running_tab(&node, &data) {
            running.push(t);
        }
    }
    let mut exact = vec![];
    let mut near = vec![];
    for (tab, node) in running {
        let target = format!("{tab}@{node}");
        if tab == name {
            exact.push(target);
        } else if fleetlayer_protocol::names::similar(name, &tab)
            && crate::authz::may_read(app, tenant, from, &target).await
        {
            near.push(target);
        }
    }
    exact.sort();
    exact.dedup();
    match exact.len() {
        1 => Ok(exact.remove(0)),
        0 => {
            near.sort();
            near.dedup();
            near.truncate(3);
            Err(RpcError::no_such(&format!("no session named '{name}' on any node"), near))
        }
        _ => {
            let mut shown = vec![];
            for t in &exact {
                if crate::authz::may_read(app, tenant, from, t).await {
                    shown.push(t.clone());
                }
            }
            Err(RpcError::refused(format!(
                "{name} is ambiguous: {} sessions have that name{}; add @<node>",
                exact.len(),
                if shown.is_empty() { String::new() } else { format!(" ({})", shown.join(", ")) }
            )))
        }
    }
}

/// Up to three known node names `node` likely meant (contained, or a typo away).
pub fn suggest_nodes(known: &[String], node: &str) -> Vec<String> {
    known.iter().filter(|n| fleetlayer_protocol::names::similar(node, n)).take(3).cloned().collect()
}

/// Deliver to `<name>@<node>` through that node's link.
pub async fn deliver(app: &App, tenant: &str, target: &str, mut d: DeliverRequest) -> Result<Delivered, RpcError> {
    let (name, node) =
        split_target(target).ok_or_else(|| RpcError::invalid_params(format!("{target} isn't <session>@<node>")))?;
    d.name = name.into();
    let Some(peer) = app.links.peer(tenant, node).await else {
        let known: Vec<String> =
            crate::db::nodes(&app.db, tenant).await.map_err(RpcError::internal)?.into_iter().map(|n| n.name).collect();
        if known.iter().any(|n| n == node) {
            return Err(RpcError::not_here(format!("node {node} is offline, so {target} can't be reached now")));
        }
        return Err(RpcError::no_such(&format!("no node named '{node}'"), suggest_nodes(&known, node)));
    };
    // A message's target node answers within what its sender still waits (sc-9944): told how long that is, less the
    // way back, so it never hands over a message nobody waits for the answer to. An event or a notice nobody waits on
    // keeps the node's own times (a session coming back in its tab is still waited for).
    let wait = match d.deadline_ms {
        Some(ms) => {
            let wait = Duration::from_millis(ms);
            d.deadline_ms = Some(wait.saturating_sub(HOP_MARGIN).as_millis() as u64);
            wait
        }
        None => DELIVER_TIMEOUT,
    };
    peer.request_within(l::method::DELIVER, &d, wait).await
}

static SEALED_NAMES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `sealed_names` (sc-9581): nodes say so in the fleet listing, and seal the names of sessions they send to on other
/// nodes from then on.
pub fn seal_names(on: bool) {
    SEALED_NAMES.store(on, std::sync::atomic::Ordering::Relaxed);
}

mod resume;
pub use resume::{resume_as_person, resume_as_person_with};

pub fn names_sealed() -> bool {
    SEALED_NAMES.load(std::sync::atomic::Ordering::Relaxed)
}

/// Whether `node`'s session names are sealed: the plane seals every node's, or that node seals its own (sc-10086).
pub async fn names_sealed_on(app: &App, tenant: &str, node: &str) -> bool {
    names_sealed() || crate::authz::sealing_nodes(&app.db, tenant).await.is_ok_and(|n| n.iter().any(|n| n == node))
}

/// How long a node gets to resolve a sealed address: its restart window (a session coming back in its tab) included.
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(20);

/// `<session id>@<node>` for a sealed address to `@<node>`, as that node resolves it (`link/resolve`). Its refusals
/// (no such session, a name several have) reach the sender in its words; an offline node is refused as a delivery to
/// it is.
pub async fn resolve_sealed(app: &App, tenant: &str, to: &str, address: &Value) -> Result<String, RpcError> {
    let node = to
        .strip_prefix('@')
        .filter(|n| !n.is_empty() && !n.contains('@'))
        .ok_or_else(|| RpcError::invalid_params(format!("a sealed address goes to @<node>, not {to}")))?;
    let Some(peer) = app.links.peer(tenant, node).await else {
        let known = crate::db::nodes(&app.db, tenant).await.map_err(RpcError::internal)?;
        if known.iter().any(|n| n.name == node) {
            return Err(RpcError::not_here(format!("node {node} is offline, so the session can't be reached now")));
        }
        let names: Vec<String> = known.into_iter().map(|n| n.name).collect();
        return Err(RpcError::no_such(&format!("no node named '{node}'"), suggest_nodes(&names, node)));
    };
    let r: Value = peer
        .request_within(l::method::RESOLVE, &l::ResolveRequest { address: address.clone() }, RESOLVE_TIMEOUT)
        .await?;
    let id = r["sessionId"].as_str().filter(|id| !id.is_empty() && !id.contains(['@', ' ', '\n']));
    let id =
        id.ok_or_else(|| RpcError::internal(format!("node {node} answered a sealed address with no session ID")))?;
    Ok(format!("{id}@{node}"))
}

/// [`resolve_sealed`] for a request from `from` (`verb`: `message`, or `read` for a session action, transcript read or
/// terminal), which mustn't learn more by asking than it could by sending: a node that may write only to paired
/// sessions is held to them before anything is asked, and a caller the policy doesn't let `verb` every session on the
/// target node gets [`not_yours`] whatever the node answers, as it does for a session it's denied once resolved, so it
/// can't tell a denied name from a missing one. (One that may read every session there sees their names anyway.)
async fn resolve_for(
    app: &App,
    tenant: &str,
    from: &str,
    to: &str,
    address: &Value,
    verb: &str,
) -> Result<String, RpcError> {
    let node = to.strip_prefix('@').unwrap_or(to);
    crate::peer_msgs::contained_on(&app.db, tenant, from, node).await?;
    // Only the node's own answer can say anything about a name; an offline or unknown node is said as before.
    let linked = app.links.peer(tenant, node).await.is_some();
    match resolve_sealed(app, tenant, to, address).await {
        Ok(id) => Ok(id),
        Err(e) if !linked || e.code == fleetlayer_protocol::rpc::code::INVALID_PARAMS => Err(e),
        Err(e) => {
            if may_all_on(app, tenant, from, node, verb).await {
                Err(e)
            } else {
                Err(not_yours(from, node, verb))
            }
        }
    }
}

/// A session action, transcript read or terminal that names its session by sealed address: `session` becomes the ID
/// `node` answers with ([`resolve_for`], as `read`). Whether it was sealed, for [`masked`].
pub async fn unseal_target(
    app: &App,
    tenant: &str,
    caller: &str,
    node: &str,
    session: &mut String,
    address: Option<&Value>,
) -> Result<bool, RpcError> {
    let Some(address) = address else {
        if session.is_empty() {
            return Err(RpcError::invalid_params("no session named: give its tab or ID, or its sealed address"));
        }
        return Ok(false);
    };
    let id = resolve_for(app, tenant, caller, &format!("@{node}"), address, "read").await?;
    *session = id.rsplit_once('@').map(|(id, _)| id.to_string()).unwrap_or_default();
    Ok(true)
}

/// A refusal of a request whose session was named by sealed address: [`not_yours`] for a caller that may not read
/// that session, so a denied name looks like a missing one; otherwise the refusal as it was. A rate limit counts
/// refused attempts too and names the session's ID, so it's masked the same way.
pub async fn masked(app: &App, tenant: &str, caller: &str, node: &str, session: &str, e: RpcError) -> RpcError {
    use fleetlayer_protocol::rpc::code;
    if e.code != code::REFUSED && e.code != code::RATE_LIMITED {
        return e;
    }
    let names = crate::authz::session_names(app, tenant, &format!("{session}@{node}")).await;
    if crate::authz::may_names(app, tenant, caller, "read", &names, false).await {
        e
    } else {
        not_yours(caller, node, "read")
    }
}

/// The one refusal a caller that may not `verb` every session on `node` gets for a sealed address that doesn't reach a
/// session it may: missing, ambiguous, stopped and denied alike.
fn not_yours(from: &str, node: &str, verb: &str) -> RpcError {
    let may = if verb == "message" { "message" } else { "reach" };
    RpcError::refused(format!("{from} may {may} no session by that name on {node}"))
}

/// Whether `from` may `verb` (`message`, or `read`) every running session on `node`, and so learns nothing from the
/// node's own answer.
async fn may_all_on(app: &App, tenant: &str, from: &str, node: &str, verb: &str) -> bool {
    let Ok(sessions) = crate::db::node_sessions(&app.db, tenant, node).await else { return false };
    for s in sessions {
        let running = s["ended"].is_null() && s["meta"]["running"] != json!(false);
        let Some(id) = s["sessionId"].as_str().filter(|id| running && !id.is_empty()) else { continue };
        let names = crate::authz::session_names(app, tenant, &format!("{id}@{node}")).await;
        if !crate::authz::may_names(app, tenant, from, verb, &names, false).await {
            return false;
        }
    }
    true
}

/// Hand an event to a plugin on `node` that subscribes to its channel.
pub async fn deliver_to_plugin(
    app: &App,
    tenant: &str,
    node: &str,
    plugin: &str,
    id: i64,
    e: &Event,
    source: &str,
) -> Result<(), RpcError> {
    let Some(peer) = app.links.peer(tenant, node).await else {
        return Err(RpcError::not_here(format!("node {node} is offline, so plugin {plugin} can't be reached now")));
    };
    let req = l::EventDeliverRequest {
        plugin: plugin.into(),
        delivery: fleetlayer_protocol::ext::EventDelivery { id, event: e.clone(), source: source.into() },
    };
    peer.request_within::<_, serde_json::Value>(l::method::EVENT_DELIVER, &req, DELIVER_TIMEOUT).await.map(|_| ())
}

/// A first prompt, handoff or other text from a sender that reads untrusted input, framed as outside data with a
/// fresh token, the warning before and after (sc-9161).
pub(crate) fn untrusted_text(text: String) -> String {
    fleetlayer_protocol::ext::untrusted_prompt(&text, &outside_token())
}

/// `text` from `from`, with the outside-data notice when `from` reads untrusted input.
pub async fn mark_untrusted(app: &App, tenant: &str, from: &str, text: String) -> String {
    if crate::authz::untrusted(app, tenant, from).await { untrusted_text(text) } else { text }
}

/// The mark a team's session's words carry into a person's own session (sc-10256), so the receiving agent knows the
/// whole team can steer the sender and keeps its person's private context out of its answer.
pub const TEAM_MARK: &str = fleetlayer_protocol::ext::TEAM_MARK;

/// A first prompt's line naming its sender (`Message from <label> via Fleetlayer:`) with [`TEAM_MARK`] after the label.
fn team_marked(text: String) -> String {
    fleetlayer_protocol::ext::team_marked_prompt(&text)
}

/// Start or resume a session on another node for a caller on `from_node`, after `start` on `<tab>@<node>`.
pub async fn start_session(
    app: &App,
    tenant: &str,
    from_node: &str,
    t: l::SessionStart,
) -> Result<l::SessionStarted, RpcError> {
    let via = if t.spec.resume.is_some() { "resume" } else { "start" };
    start_session_via(app, tenant, from_node, t, via).await
}

/// [`start_session`], recording the caller as the new session's parent with `via` (`start`, `resume`, `handoff`).
pub async fn start_session_via(
    app: &App,
    tenant: &str,
    from_node: &str,
    t: l::SessionStart,
    via: &str,
) -> Result<l::SessionStarted, RpcError> {
    // The caller is one of the node's sessions (its tab), its shell (`-`), or one of its plugins (`plugin:<name>`).
    let plugin_ok = |n: &str| {
        !n.is_empty() && n.len() <= 64 && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    };
    if t.caller.contains('@') || (t.caller.contains(':') && !t.caller.strip_prefix("plugin:").is_some_and(plugin_ok)) {
        return Err(RpcError::invalid_params("caller is a tab, -, or plugin:<name>"));
    }
    // Names a person reads in the approval (`fleetlayer_protocol::plain`): no line breaks, hidden or control characters
    // that could make one read as something else.
    let shown =
        |n: &str| n.len() <= 128 && !n.chars().any(|c| c.is_control() || fleetlayer_protocol::plain::is_hidden(c));
    if !shown(&t.caller) {
        return Err(RpcError::invalid_params("the caller's name has control or hidden characters, or is too long"));
    }
    if let Some(tab) = &t.spec.tab
        && (!shown(tab) || tab.contains('@') || tab.contains(':'))
    {
        return Err(RpcError::invalid_params(
            "a tab name is at most 128 characters, with no @, :, control or hidden characters (zero-width joiners and \
             variation selectors count, so an emoji built from them, like ✔️ or 👩‍💻, can't be used; one like ✅ can)",
        ));
    }
    if t.address.is_some() && t.spec.tab.is_some() {
        return Err(RpcError::invalid_params("a start names its tab once: in the clear or sealed"));
    }
    let caller = format!("{}@{from_node}", t.caller);
    crate::peer_msgs::refuse_contained(&app.db, tenant, &caller, "start or resume sessions").await?;
    // The tier it's given once running is part of what an approval of it says yes to, and is set here, not by a later
    // `link/session_tier` the approval never saw (sc-9655).
    let tier = t.tier;
    if tier.is_some_and(|t| !(1..=9).contains(&t)) {
        return Err(RpcError::invalid_params("a tier is 1 (pauses first) to 9"));
    }
    let bound = tier.map(|_| start_spec_tiered(&t, tier));
    let node = t.node.clone();
    let mut started = start_checked(app, tenant, &caller, t, via, bound).await?;
    if let Some(tier) = tier {
        let set = match started.session_id.as_deref() {
            Some(id) => {
                crate::pausing::tier_new_session(app, tenant, &node, id, tier, &caller).await.map_err(|e| e.to_string())
            }
            None => Err("the node didn't say which session it started".to_string()),
        };
        match set {
            Ok(()) => started.tier = Some(tier),
            Err(e) => {
                tracing::warn!(node = %node, "setting a new session's tier: {e}");
                started.tier_error = Some(format!("it started without its tier {tier}: {e}"));
            }
        }
    }
    Ok(started)
}

/// A start a subscription makes (`starts.rs`), by `-@<node>`: its approval is bound to `bound` (what the person
/// approves: the subscription, and the session it starts or resumes, never the event in its first prompt, which each
/// event changes), so once approved, the next try with the newest event goes ahead.
pub async fn start_for_subscription(
    app: &App,
    tenant: &str,
    t: l::SessionStart,
    bound: (String, String),
) -> Result<l::SessionStarted, RpcError> {
    let caller = format!("-@{}", t.node);
    // A subscription made before its node hosted an agent that talks to other fleets starts nothing now.
    crate::peer_msgs::refuse_contained(&app.db, tenant, &caller, "start sessions from a subscription").await?;
    start_checked(app, tenant, &caller, t, "subscription", Some(bound)).await
}

/// A signed-in person starts a new session from a device or the dashboard (`POST /v1/sessions/start`): checked as their
/// `start` on `<tab>@<node>` with the start's spec bound to any approval, like `fleetlayer session start`, and audited
/// as them. Its first prompt is the person's own words, with the line naming them (and `via`, where they typed it) in
/// front on a node they don't own. Nobody is told when it's done: the person's app watches its status.
pub async fn start_as_person(
    app: &App,
    tenant: &str,
    person: &str,
    node: &str,
    mut spec: l::StartSpec,
    via: &str,
    tier: Option<u8>,
) -> Result<l::SessionStarted, RpcError> {
    if node.is_empty() || node.len() > 128 || node.contains('@') || node.chars().any(char::is_control) {
        return Err(RpcError::invalid_params("say which node"));
    }
    let shown =
        |n: &str| n.len() <= 128 && !n.chars().any(|c| c.is_control() || fleetlayer_protocol::plain::is_hidden(c));
    match spec.tab.as_deref() {
        Some(tab)
            if !tab.is_empty() && shown(tab) && !tab.contains('@') && !tab.contains(':') && !tab.starts_with('-') => {}
        _ => {
            return Err(RpcError::invalid_params(
                "a session needs a name: at most 128 characters, not starting with -, with no @, :, control or hidden \
                 characters",
            ));
        }
    }
    if spec.cwd.as_deref().is_none_or(|c| !c.starts_with('/')) {
        return Err(RpcError::invalid_params("say which folder it works in, as a full path"));
    }
    if spec.resume.is_some() || spec.profile.is_some() {
        return Err(RpcError::invalid_params("a new session doesn't resume one or take a profile"));
    }
    if tier.is_some_and(|t| !(1..=9).contains(&t)) {
        return Err(RpcError::invalid_params("a tier is 1 (pauses first) to 9"));
    }
    harness_offered(app, tenant, node, &spec).await?;
    // Who said the first prompt is the control plane's word alone, never the request's.
    spec.speaker = None;
    // The first prompt is what the person says, checked as a say is (no control characters, no line that's a command
    // or a shell line, within its length), with the line naming them in front on a node they don't own.
    let prompt = spec.prompt.take();
    persons_first_prompt(app, tenant, person, node, prompt.as_deref(), Some(via), &mut spec).await?;
    let t = person_start(node, spec);
    // The tier it's given once running is part of what an approval of it says yes to.
    let bound = tier.map(|_| start_spec_tiered(&t, tier));
    start_checked(app, tenant, person, t, "start", bound).await
}

/// A person's first prompt into `spec`, checked as a say is (no control characters, no line that's a command or a
/// shell line, within its length), with the line naming them (and `via`) in front on a node they don't own.
async fn persons_first_prompt(
    app: &App,
    tenant: &str,
    person: &str,
    node: &str,
    prompt: Option<&str>,
    via: Option<&str>,
    spec: &mut l::StartSpec,
) -> Result<(), RpcError> {
    let Some(p) = prompt.filter(|p| !p.trim().is_empty()) else { return Ok(()) };
    let p = l::sayable(p).map_err(RpcError::invalid_params)?;
    let p = match speaker_line(app, tenant, person, node, via).await? {
        Some(s) => {
            let named = l::sayable(&format!("{}{p}", s.line))
                .map_err(|e| RpcError::invalid_params(format!("{e} (with the line naming you in front)")))?;
            record_named(app, tenant, node, person, &s, &named).await?;
            spec.speaker = Some(s.told(person));
            named
        }
        None => p,
    };
    spec.prompt = Some(p);
    Ok(())
}

/// A start a person asks for, as the control plane sends it.
fn person_start(node: &str, spec: l::StartSpec) -> l::SessionStart {
    l::SessionStart {
        node: node.to_string(),
        spec,
        caller: String::new(),
        caller_session_id: None,
        justification: None,
        tier: None,
        address: None,
        prompt_sealed: false,
    }
}

/// Only a harness the node offers, on every start (an agent's, a subscription's, a handoff, a person's): a session
/// manager (tmux, Rex) runs the harness's name as a program, and node.yaml's arguments for it (its permission mode
/// among them) are found by that name, so any other name would run any program, without the mode the person set.
async fn harness_offered(app: &App, tenant: &str, node: &str, spec: &l::StartSpec) -> Result<(), RpcError> {
    // A preset's harness is checked as a named one is.
    let from_preset = match &spec.preset {
        Some(name) => app
            .links
            .presets
            .lock()
            .await
            .get(&(tenant.to_string(), node.to_string()))
            .and_then(|p| p.iter().find(|p| &p.name == name).map(|p| p.harness.clone())),
        None => None,
    };
    let Some(h) = spec.harness.as_ref().or(from_preset.as_ref()) else { return Ok(()) };
    let offered =
        app.links.harnesses.lock().await.get(&(tenant.to_string(), node.to_string())).cloned().unwrap_or_default();
    if offered.iter().any(|o| &o.name == h) {
        return Ok(());
    }
    let names: Vec<&str> = offered.iter().map(|o| o.name.as_str()).collect();
    let offers = if names.is_empty() { "none, or it isn't linked".to_string() } else { names.join(", ") };
    Err(RpcError::refused(format!("{node} doesn't offer the harness {h:?} (it offers: {offers})")))
}

/// Start or resume for `caller` (`<tab>@<node>`, `plugin:<name>@<node>` or `person:<handle>`), once its name is known
/// good: limits, the policy's `start`, then the node.
async fn start_checked(
    app: &App,
    tenant: &str,
    caller: &str,
    t: l::SessionStart,
    via: &str,
    bound: Option<(String, String)>,
) -> Result<l::SessionStarted, RpcError> {
    let caller = caller.to_string();
    harness_offered(app, tenant, &t.node, &t.spec).await?;
    // A tab sealed to its node can't be matched against rules that name some sessions there and not others: such a
    // start is refused, never let past a rule it might break (sc-9581).
    if t.address.is_some() {
        let policy = app.authz.policy(&app.db, tenant).await.map_err(RpcError::internal)?;
        if let Some(p) = policy.names_sessions_on(&t.node) {
            return Err(RpcError::refused(format!(
                "the access rules name some sessions on {} and not others ({p}), and this start's tab is sealed, so \
                 the control plane can't check it against them: nothing started (sealed names need rules that treat \
                 a node's sessions alike)",
                t.node
            )));
        }
    }
    // A resume with no tab goes under the session's own, as the plane knows it, never one the node picks (its own record
    // of the tab, or `resumed <id>`): a name nobody checked (sc-11233). The node refuses a tab that's taken, never
    // opening it under another. Not for a person or the session's own node's shell, who may rename it anyway (a
    // subscription's resume goes under the tab its node knows).
    let mut t = t;
    if let Some(id) = t.spec.resume.clone()
        && t.spec.tab.is_none()
        && !caller.starts_with("person:")
        && caller != format!("-@{}", t.node)
        && t.address.is_none()
        && let Some(own) = own_tab(app, tenant, &id, &t.node).await
    {
        t.spec.tab = Some(own);
    }
    // A resume may not name its tab: the policy sees the session ID in its place.
    let name = t.spec.tab.clone().or(t.spec.resume.clone()).unwrap_or_default();
    let target = format!("{name}@{}", t.node);
    // A start past its limits, or onto a full node, is refused before anything is asked or an approval spent.
    crate::authz::start_limit_check(app, tenant, &caller, &target).await?;
    crate::room::check(app, tenant, &caller, &t.node).await?;
    let to_spend = check_start(app, tenant, &caller, &target, &t, bound).await?;
    let record = crate::authz::reserve_start(app, tenant, &caller, &target).await?;
    if !crate::approvals::spend_all(&app.db, tenant, &to_spend).await.map_err(RpcError::internal)? {
        crate::authz::start_failed(app, record).await;
        return Err(RpcError::refused("that start's approval was used just now: ask again"));
    }
    let (notify, prompted, child_node) = (t.spec.notify, t.spec.prompt.is_some() || t.prompt_sealed, t.node.clone());
    let caller_session_id = t.caller_session_id.clone();
    let resumed = t.spec.resume.clone();
    let started = serve_start(app, tenant, &caller, t).await;
    if let Err(e) = &started
        && definitely_not_started(e)
    {
        crate::authz::start_failed(app, record).await;
    }
    // A resume makes nobody its parent (sc-11233): the parent it had stands again if it's still running. Its first
    // prompt is the caller's message, so the session may answer it, as any message.
    if let (Ok(s), Some(id)) = (&started, &resumed) {
        if let Err(e) =
            crate::parents::resumed(app, tenant, &child_node, id, started_name(s), s.session_id.as_deref()).await
        {
            tracing::warn!(child = %format!("{id}@{child_node}"), "restoring a resumed session's parent: {e}");
        }
        if prompted && crate::parents::kind_of(&caller) != "shell" {
            let into = [s.session_id.as_deref().unwrap_or(id), started_name(s)];
            for to in into.iter().collect::<std::collections::BTreeSet<_>>() {
                if let Err(e) = crate::acl::log_message(&app.db, tenant, &caller, &format!("{to}@{child_node}")).await {
                    tracing::warn!("noting a resume's first prompt as a message: {e}");
                }
            }
        }
        return started;
    }
    // A person who starts a session isn't its parent: nobody is told when it's done. Nor is a shell (`-@node`, any
    // process of that node's user) on another node (sc-11233): a parent may close and read its children.
    if let Ok(s) = &started
        && !caller.starts_with("person:")
        && (crate::parents::kind_of(&caller) != "shell" || caller == format!("-@{child_node}"))
        && let Err(e) = crate::parents::record(
            app,
            tenant,
            &child_node,
            started_name(s),
            s.session_id.as_deref(),
            &caller,
            caller_session_id.as_deref(),
            via,
            notify,
            prompted,
        )
        .await
    {
        tracing::warn!(child = %format!("{}@{child_node}", s.tab), "recording a session's parent: {e}");
    }
    started
}

/// The tab the session `id` on `node` has now, as its node last reported: none when the plane knows no tab for it.
async fn own_tab(app: &App, tenant: &str, id: &str, node: &str) -> Option<String> {
    let names = crate::authz::session_names(app, tenant, &format!("{id}@{node}")).await;
    let (tab, _) = names.first()?.rsplit_once('@')?;
    (tab != id && !tab.is_empty()).then(|| tab.to_string())
}

/// The name a started session goes by for the control plane: its tab, or its session ID when it was started by sealed
/// tab (sc-9581), which the plane never reads.
pub fn started_name(s: &l::SessionStarted) -> &str {
    match (s.tab.as_str(), s.session_id.as_deref()) {
        ("", Some(id)) => id,
        (tab, _) => tab,
    }
}

/// Whether a failed start certainly didn't happen (refused, or never reached the node), so it doesn't count against
/// the caller's limits. A timeout or a lost link may have started it, so those still count.
fn definitely_not_started(e: &RpcError) -> bool {
    use fleetlayer_protocol::rpc::code;
    // a session that opened and waits at its startup screen is marked so (sc-9944)
    let opened = e.data.as_ref().is_some_and(|d| d["mayHaveArrived"] == true);
    !opened
        && matches!(
            e.code,
            code::REFUSED
                | code::INVALID_PARAMS
                | code::NO_SUCH
                | code::UNKNOWN_SESSION
                | code::NOT_HERE
                | code::METHOD_NOT_FOUND
                | code::BUSY
        )
}

/// What a start's approval is bound to and shows: its whole spec, the first prompt by its length and hash. Answers
/// (the hash, the detail the person sees).
pub fn start_spec(t: &l::SessionStart) -> (String, String) {
    start_spec_tiered(t, None)
}

/// A JSON object of `fields` in the order given, each value already JSON: what an approval's hash is taken over. Written
/// out by hand so the text, and the hash, never depend on how `serde_json::Value` orders an object's keys, which changes
/// with its `preserve_order` feature (on whenever another crate in the build turns it on, sc-9656). The order is the one
/// every release and image build gave these objects (each also builds a crate that turns the feature on), so approvals
/// given before keep matching.
pub(crate) fn canonical(fields: &[(&str, String)]) -> String {
    let body: Vec<String> = fields.iter().map(|(k, v)| format!("{}:{v}", serde_json::Value::from(*k))).collect();
    format!("{{{}}}", body.join(","))
}

/// A string as JSON text, or `null`.
pub(crate) fn json_text(v: Option<&str>) -> String {
    v.map_or_else(|| "null".to_string(), |v| serde_json::Value::from(v).to_string())
}

/// [`start_spec`], with the usage tier the new session will be given (a person's start from the apps sets it once
/// the session is running), so an approved start can't be given another tier afterwards.
pub fn start_spec_tiered(t: &l::SessionStart, tier: Option<u8>) -> (String, String) {
    use sha2::Digest;
    let prompt = t.spec.prompt.as_deref().map(|p| (p.len(), hex::encode(sha2::Sha256::digest(p.as_bytes()))));
    let j = |v: Option<&str>| json_text(v);
    let mut fields: Vec<(&str, String)> = vec![
        ("node", j(Some(&t.node))),
        ("tab", j(t.spec.tab.as_deref())),
        ("cwd", j(t.spec.cwd.as_deref())),
        ("harness", j(t.spec.harness.as_deref())),
        ("model", j(t.spec.model.as_deref())),
        ("effort", j(t.spec.effort.as_deref())),
        ("resume", j(t.spec.resume.as_deref())),
        ("prompt", j(prompt.as_ref().map(|(_, h)| h.as_str()))),
    ];
    // Only when given, so a start that names none is bound to the same hash as before managers could be named.
    if let Some(m) = &t.spec.manager {
        fields.push(("manager", j(Some(m))));
    }
    // Likewise only when given.
    if let Some(tier) = tier {
        fields.push(("tier", tier.to_string()));
    }
    // A sealed tab, by the hash of its envelope: an approval of one sealed start is spent on that start alone.
    let sealed = t.address.as_ref().map(|a| hex::encode(sha2::Sha256::digest(a.to_string().as_bytes())));
    if let Some(h) = &sealed {
        fields.push(("address", j(Some(h))));
    }
    let hash = hex::encode(sha2::Sha256::digest(canonical(&fields).as_bytes()));
    let mut detail = match (&t.spec.tab, &t.spec.resume) {
        (Some(tab), Some(id)) => format!("resume session {id} as {tab} on {}", t.node),
        (None, Some(id)) => format!("resume session {id} on {}", t.node),
        (Some(tab), None) => format!("start {tab} on {}", t.node),
        (None, None) if sealed.is_some() => format!("start a session on {} (its tab sealed to that node)", t.node),
        (None, None) => format!("start a session on {}", t.node),
    };
    if let Some(cwd) = &t.spec.cwd {
        detail.push_str(&format!(" in {cwd}"));
    }
    let how: Vec<String> =
        [("harness", &t.spec.harness), ("model", &t.spec.model), ("effort", &t.spec.effort), ("in", &t.spec.manager)]
            .iter()
            .filter_map(|(k, v)| v.as_ref().map(|v| format!("{k} {v}")))
            .collect();
    if !how.is_empty() {
        detail.push_str(&format!(" ({})", how.join(", ")));
    }
    if let Some((len, h)) = &prompt {
        detail.push_str(&format!(", first prompt of {len} bytes (sha256 {})", &h[..12]));
    }
    // Sealed inside the address (sc-10391), so bound by its hash above, but nobody here can read it: say so.
    if t.prompt_sealed {
        detail.push_str(&format!(". The first message is sealed to {}: it can't be shown here", t.node));
    }
    if let Some(tier) = tier {
        detail.push_str(&format!(", usage tier {tier}"));
    }
    (hash, detail)
}

/// `start` on `target` for `caller`, the approval bound to the whole spec. A resume is also checked as `start` on the
/// session it resumes, under every name it goes by, whatever tab it's given, and its first prompt as a message into
/// it. A resume makes nobody its parent (sc-11233), so under the session's own tab it needs neither `close` nor `read`
/// of it; under another tab it still needs both. Answers the approvals to spend once the start is counted.
async fn check_start(
    app: &App,
    tenant: &str,
    caller: &str,
    target: &str,
    t: &l::SessionStart,
    bound: Option<(String, String)>,
) -> Result<Vec<String>, RpcError> {
    let why = t.justification.as_deref();
    let names = crate::authz::session_names(app, tenant, target).await;
    let (hash, detail) = bound.unwrap_or_else(|| start_spec(t));
    let call = || crate::authz::CallContext {
        args_hash: &hash,
        detail: Some(&detail),
        audit: Some(&detail),
        always_ask: false,
        once: false,
        owner: None,
    };
    let mut to_spend = vec![];
    // A resume is decided as a start of the session it resumes, under that session's own names, as well as of the tab
    // it's given: a new tab name never takes it outside what the caller may start.
    if let Some(id) = &t.spec.resume {
        let resumed = format!("{id}@{}", t.node);
        let resumed_names = crate::authz::session_names(app, tenant, &resumed).await;
        let out = crate::authz::check_names(app, tenant, caller, "start", &resumed_names, Some(call()), why).await?;
        if let Some(e) = out.refusal {
            return Err(e);
        }
        to_spend.extend(out.to_spend);
        let own_shell = caller == format!("-@{}", t.node);
        // Under another tab than its own, the session would go by a name whose allow rules are someone else's (allow
        // rules are decided under the tab a session has now): taking it there takes it over, so that still needs
        // `close` and `read` of it, as a resume always did before sc-11233. A session the plane hasn't seen with a
        // tab counts as renamed by any tab, and so does a sealed tab. Not asked of a person, nor of the session's own
        // node's shell.
        // A sealed tab can't be compared, and with no tab the session takes whatever the node gives it (its own tab is
        // filled in already when the plane knows one).
        let renamed = t.address.is_some()
            || match &t.spec.tab {
                Some(tab) => resumed_names.first().map(String::as_str) != Some(format!("{tab}@{}", t.node).as_str()),
                None => true,
            };
        if renamed && !own_shell && !caller.starts_with("person:") {
            let once = || crate::authz::CallContext { once: true, ..call() };
            for verb in ["close", "read"] {
                let out =
                    crate::authz::check_names(app, tenant, caller, verb, &resumed_names, Some(once()), why).await?;
                if let Some(e) = out.refusal {
                    if out.pending.is_some() {
                        return Err(e);
                    }
                    let message = format!(
                        "{} (resuming a session under another tab than its own takes it over, so it needs close and \
                         read of it; resume it under its own tab, or without --tab)",
                        e.message
                    );
                    return Err(RpcError { message, ..e });
                }
                to_spend.extend(out.to_spend);
            }
        }
        // Its first prompt goes into the session as the caller's message would, so it needs what that message needs.
        // Not asked of the session's own node's shell (a subscription's resume, inside that node's own trust boundary).
        if (t.spec.prompt.is_some() || t.prompt_sealed) && !own_shell {
            let once = || crate::authz::CallContext { once: true, ..call() };
            let out =
                crate::authz::check_names(app, tenant, caller, "message", &resumed_names, Some(once()), why).await?;
            if let Some(e) = out.refusal {
                if out.pending.is_some() {
                    return Err(e);
                }
                let message = format!("{} (a resume's first prompt is a message into that session)", e.message);
                return Err(RpcError { message, ..e });
            }
            to_spend.extend(out.to_spend);
        }
    }
    let out = crate::authz::check_names(app, tenant, caller, "start", &names, Some(call()), why).await?;
    if let Some(e) = out.refusal {
        return Err(e);
    }
    to_spend.extend(out.to_spend);
    to_spend.sort();
    to_spend.dedup();
    Ok(to_spend)
}

/// Start or resume a session on `t.node` for `caller`, already allowed.
async fn serve_start(
    app: &App,
    tenant: &str,
    caller: &str,
    mut t: l::SessionStart,
) -> Result<l::SessionStarted, RpcError> {
    let caller = caller.to_string();
    let server = app
        .links
        .peer(tenant, &t.node)
        .await
        .ok_or_else(|| RpcError::not_here(format!("node {} is offline", t.node)))?;
    // A speaker only as `start_as_person` named them: a node's or an agent's start never names one.
    if t.spec.speaker.as_ref().is_some_and(|s| s.person != caller) {
        t.spec.speaker = None;
    }
    // A first prompt from an agent that reads untrusted input is outside data, as its messages are, and so is one from
    // a team's agent into a session on a person's own machine (sc-10304), as its messages there are (sc-10256).
    // Named as `start_checked` names it: the tab, or the session ID a resume names.
    let name = t.spec.tab.as_deref().or(t.spec.resume.as_deref()).filter(|n| !n.is_empty()).unwrap_or("new");
    let into = format!("{name}@{}", t.node);
    let (mut untrusted, mut team) = (false, false);
    if let Some(text) = t.spec.prompt.take() {
        t.spec.prompt = Some(if crate::authz::team_to_person(app, tenant, &caller, &into).await {
            untrusted_text(team_marked(text))
        } else {
            mark_untrusted(app, tenant, &caller, text).await
        });
    } else if t.prompt_sealed {
        // Sealed to the node (sc-10391): it frames the prompt with these marks.
        team = crate::authz::team_to_person(app, tenant, &caller, &into).await;
        untrusted = team || crate::authz::untrusted(app, tenant, &caller).await;
    }
    let serve = l::SessionServe { spec: t.spec, caller, address: t.address, untrusted, team };
    server.request_within(l::method::SESSION_SERVE, &serve, START_TIMEOUT).await
}

/// Start a guest's interview on one of its door's interviewer nodes (`interviews`), as `plugin:guests@<node>`: the
/// admin who named the node in the door's interviewers is what allows it, so no policy is asked. The node builds the
/// session's arguments itself (the `interviewer` profile).
pub async fn serve_interview(
    app: &App,
    tenant: &str,
    node: &str,
    spec: l::StartSpec,
) -> Result<l::SessionStarted, RpcError> {
    let caller = format!("plugin:guests@{node}");
    let t = l::SessionStart {
        node: node.into(),
        spec,
        caller: "plugin:guests".into(),
        caller_session_id: None,
        justification: None,
        tier: None,
        address: None,
        prompt_sealed: false,
    };
    serve_start(app, tenant, &caller, t).await
}

/// End a guest's interview on its node (`interviews`): closed, its transcript handed back, its files wiped.
pub async fn end_interview(
    app: &App,
    tenant: &str,
    node: &str,
    e: l::InterviewEnd,
) -> Result<l::InterviewEnded, RpcError> {
    let server =
        app.links.peer(tenant, node).await.ok_or_else(|| RpcError::not_here(format!("node {node} is offline")))?;
    server.request_within(l::method::INTERVIEW_END, &e, Duration::from_secs(60)).await
}

/// Close, answer or type a command into a session on another node for a caller on `from_node`, after `close`,
/// `answer` or `command` on `<session>@<node>`. An answer or a command, once typed in, is written to the audit log
/// with what was typed.
pub async fn act_session(
    app: &App,
    tenant: &str,
    from_node: &str,
    r: l::SessionActRequest,
) -> Result<l::SessionActed, RpcError> {
    // A node names its own sessions (a tab), its plugins (`plugin:<name>`) or its shell (`-`), never a person, a
    // service or anything else a rule could name (`page:`, `app:`, `host:`...).
    let plugin = r.caller.strip_prefix("plugin:");
    let plain = |c: &str| !c.is_empty() && !c.contains([':', '@']);
    if !plugin.map_or(plain(&r.caller), plain) {
        return Err(RpcError::invalid_params(format!("{} isn't a caller a node can name", r.caller)));
    }
    let caller = format!("{}@{from_node}", r.caller);
    let mut session = r.session;
    let sealed = unseal_target(app, tenant, &caller, &r.node, &mut session, r.address.as_ref()).await?;
    match act_as(app, tenant, &caller, &session, &r.node, r.action, r.justification.as_deref(), false).await {
        Err(e) if sealed => Err(masked(app, tenant, &caller, &r.node, &session, e).await),
        out => out,
    }
}

/// A service closes, answers or types a command into a session, as `service:<name>` (`POST /v1/sessions/act`).
/// Never `say`: only a person says something.
pub async fn act_as_service(
    app: &App,
    tenant: &str,
    service: &str,
    to: &str,
    action: l::SessionAction,
    why: Option<&str>,
) -> Result<l::SessionActed, RpcError> {
    if matches!(
        action,
        l::SessionAction::Say { .. }
            | l::SessionAction::Withdraw { .. }
            | l::SessionAction::ClearInput
            | l::SessionAction::SendLeft { .. }
    ) {
        return Err(RpcError::refused(
            "only a signed-in person can say something in a session (POST /v1/sessions/say)",
        ));
    }
    let (session, node) =
        split_target(to).ok_or_else(|| RpcError::invalid_params(format!("{to} isn't <tab>@<node>")))?;
    act_as(app, tenant, &format!("service:{service}"), session, node, action, why, false).await
}

/// A signed-in person says `text` in a session (`POST /v1/sessions/say`, with a delegate token naming them or from
/// their own device): checked as their `attach` on it, typed in as their own input, and audited as them with the
/// text. No line starts with `/` or `!`. Without saying where it was written: the API uses [`say_as_person_sealed`].
#[cfg(test)]
pub async fn say_as_person(
    app: &App,
    tenant: &str,
    person: &str,
    to: &str,
    text: &str,
    id: Option<&str>,
    images: Vec<l::SayImage>,
) -> Result<l::SessionActed, RpcError> {
    say_as_person_via(app, tenant, person, to, text, id, images, vec![], None, None).await
}

/// [`say_as_person`], saying where the person wrote it (`via`: `the Fleetlayer app`, `a page's chat: <space>/<folder>`,
/// or the name of the service's token). In a session on a node whose owner isn't this person (a team's or a tenant's
/// node, someone else's machine), the text gets a first line naming them, `From <name> (<via>): `, so the agent knows
/// who is speaking and nobody's words pass for the owner's. Their own machine's sessions get it as typed.
#[cfg(test)]
pub async fn say_as_person_via(
    app: &App,
    tenant: &str,
    person: &str,
    to: &str,
    text: &str,
    id: Option<&str>,
    images: Vec<l::SayImage>,
    files: Vec<l::SayFile>,
    via: Option<&str>,
    page: Option<&str>,
) -> Result<l::SessionActed, RpcError> {
    say_as_person_sealed(app, tenant, person, to, text, id, images, files, via, page, None).await
}

/// A person's say, saying where they wrote it, with their words maybe sealed to the session's node (`sealed`, sc-10486): then this
/// plane reads none of them. It checks who's saying it, to which session, how big and how often, as for any say; the
/// node opens it, checks it, and writes the line naming the speaker itself.
pub async fn say_as_person_sealed(
    app: &App,
    tenant: &str,
    person: &str,
    to: &str,
    text: &str,
    id: Option<&str>,
    images: Vec<l::SayImage>,
    files: Vec<l::SayFile>,
    via: Option<&str>,
    page: Option<&str>,
    sealed: Option<String>,
) -> Result<l::SessionActed, RpcError> {
    if let Some(sealed) = sealed {
        return say_sealed(app, tenant, person, to, text, id, (images, files), via, page, sealed).await;
    }
    let attached = images.len() + files.len();
    let text = l::sayable_with(text, attached).map_err(RpcError::invalid_params)?;
    // Through a page's chat (the pages service names the page): someone the page was shared with for asking may say
    // this when their own access wouldn't let them (`shares::chat_opens`).
    let grant = page_grant(app, tenant, person, to, page).await?;
    let named = match split_target(to) {
        Some((_, node)) => speaker_line(app, tenant, person, node, via).await?.map(|s| (node, s)),
        None => None,
    };
    let text = match &named {
        Some((_, s)) if text.is_empty() => s.line.trim_end().to_string(),
        Some((_, s)) => format!("{}{text}", s.line),
        None => text,
    };
    // Checked again with the line in front, as the node will: a message right at the limit has no room for it.
    let text = l::sayable_with(&text, attached)
        .map_err(|e| RpcError::invalid_params(format!("{e} (with the line naming you in front)")))?;
    if let Some((node, s)) = &named {
        record_named(app, tenant, node, person, s, &text).await?;
    }
    // The cheap checks only: the pictures themselves are looked at in `act_as`, once the person is known to be
    // allowed and within their rate.
    if images.len() > l::SAY_IMAGES_MAX {
        return Err(RpcError::invalid_params(format!("at most {} pictures with one message", l::SAY_IMAGES_MAX)));
    }
    if files.len() > l::SAY_FILES_MAX {
        return Err(RpcError::invalid_params(format!("at most {} files with one message", l::SAY_FILES_MAX)));
    }
    let (session, node) =
        split_target(to).ok_or_else(|| RpcError::invalid_params(format!("{to} isn't <tab>@<node>")))?;
    let speaker = named.as_ref().map(|(_, s)| s.told(person));
    let action = l::SessionAction::Say { text, id: id.map(str::to_string), images, files, speaker, sealed: None };
    act_as_with(app, tenant, person, session, node, action, None, true, grant).await
}

/// The page-chat grant for `person` saying something in `to` through `page`, as [`say_as_person_sealed`] checks it.
async fn page_grant(
    app: &App,
    tenant: &str,
    person: &str,
    to: &str,
    page: Option<&str>,
) -> Result<Option<String>, RpcError> {
    let (Some(page), Some((session, node))) = (page, split_target(to)) else { return Ok(None) };
    let target = format!("{session}@{node}");
    if crate::shares::only_by_default(app, tenant, person, "attach", &target).await?
        && !crate::authz::denied_under_any_name(app, tenant, person, "attach", &target).await
    {
        return crate::shares::chat_opens(app, tenant, person, page, &target).await.map_err(RpcError::internal);
    }
    Ok(None)
}

/// A sealed say (sc-10486): nothing beside it in the clear, a message ID to bind it to, and no more than a say may
/// carry. The node is told who's speaking (their name and ID, never whether they own it: it checks that itself) and
/// gets the sealed words as they came.
#[allow(clippy::too_many_arguments, reason = "say_as_person_sealed's arguments, passed on")]
async fn say_sealed(
    app: &App,
    tenant: &str,
    person: &str,
    to: &str,
    text: &str,
    id: Option<&str>,
    (images, files): (Vec<l::SayImage>, Vec<l::SayFile>),
    via: Option<&str>,
    page: Option<&str>,
    sealed: String,
) -> Result<l::SessionActed, RpcError> {
    if !text.is_empty() || !images.is_empty() || !files.is_empty() {
        return Err(RpcError::invalid_params("a sealed message carries its words, pictures and files inside the seal"));
    }
    if id.is_none() {
        return Err(RpcError::invalid_params("a sealed message needs its message ID (messageId)"));
    }
    if sealed.is_empty() || sealed.len() > l::SEALED_SAY_MAX {
        return Err(RpcError::invalid_params(format!("a sealed message is at most {} MB", l::SEALED_SAY_MAX >> 20)));
    }
    let grant = page_grant(app, tenant, person, to, page).await?;
    let (session, node) =
        split_target(to).ok_or_else(|| RpcError::invalid_params(format!("{to} isn't <tab>@<node>")))?;
    let speaker = speaker_named(app, tenant, person, via).await?.map(|s| s.told(person));
    let action = l::SessionAction::Say {
        text: String::new(),
        id: id.map(str::to_string),
        images: vec![],
        files: vec![],
        speaker,
        sealed: Some(sealed),
    };
    act_as_with(app, tenant, person, session, node, action, None, true, grant).await
}

/// The longest name in a speaker line, in characters.
const SPEAKER_NAME_MAX: usize = 60;

/// One line of plain text from a name or a place: no control or hidden characters, spaces collapsed, at most `max`
/// characters.
fn plain_line(s: &str, max: usize) -> String {
    let kept: String =
        s.chars().map(|c| if c.is_control() || fleetlayer_protocol::plain::is_hidden(c) { ' ' } else { c }).collect();
    let one: Vec<&str> = kept.split_whitespace().collect();
    one.join(" ").chars().take(max).collect()
}

/// The line naming a speaker, and its parts.
struct Speaker {
    line: String,
    name: String,
    via: String,
    /// The person's ID (`p_…`).
    id: String,
}

impl Speaker {
    /// Who said it, as the session's node is told (sc-10441), to name them on its timeline inside a seal.
    fn told(&self, person: &str) -> l::SaySpeaker {
        l::SaySpeaker {
            person: person.to_string(),
            name: self.name.clone(),
            via: self.via.clone(),
            id: self.id.clone(),
        }
    }
}

/// The line naming `person` (`person:<handle>`) in front of what they say in a session on `node`, or None when they
/// own the node (a person's own machine).
async fn speaker_line(
    app: &App,
    tenant: &str,
    person: &str,
    node: &str,
    via: Option<&str>,
) -> Result<Option<Speaker>, RpcError> {
    let Some(s) = speaker_named(app, tenant, person, via).await? else { return Ok(None) };
    let fleet = app.authz.fleet(&app.db).await.map_err(RpcError::internal)?;
    if let Some(t) = fleet.tenant(tenant)
        && let Some(crate::people::Owner::Person(owner)) = t.owner_of_node(&fleet, node)
        && *owner == s.id
    {
        return Ok(None);
    }
    Ok(Some(s))
}

/// `person` (`person:<handle>`) named as a speaker, whoever owns the node: their name, where they wrote it and the
/// line a node puts in front of their words.
async fn speaker_named(app: &App, tenant: &str, person: &str, via: Option<&str>) -> Result<Option<Speaker>, RpcError> {
    let fleet = app.authz.fleet(&app.db).await.map_err(RpcError::internal)?;
    let Some(t) = fleet.tenant(tenant) else { return Ok(None) };
    let handle = person.strip_prefix("person:").unwrap_or(person);
    let Some(p) = t.people.get(handle) else { return Ok(None) };
    let display = crate::people::people(&app.db)
        .await
        .map_err(RpcError::internal)?
        .into_iter()
        .find(|x| x.id == p.id)
        .map(|x| x.display_name)
        .unwrap_or_default();
    let mut name = plain_line(&display, SPEAKER_NAME_MAX);
    if name.is_empty() {
        name = handle.to_string();
    }
    let via = via.map(|v| plain_line(v, 120)).filter(|v| !v.is_empty());
    let line = match &via {
        Some(v) => format!("From {name} ({v}): "),
        None => format!("From {name}: "),
    };
    Ok(Some(Speaker { line, name, via: via.unwrap_or_default(), id: p.id.clone() }))
}

/// The nodes that said in their hello that they seal their transcripts, by tenant (sc-10391): what people say to their
/// sessions isn't kept here. Held while the plane runs; a node says it again each time it links.
static SEALING_TRANSCRIPTS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<(String, String)>>> =
    std::sync::LazyLock::new(Default::default);

/// Record whether `node` seals its transcripts, from its hello. One that does has what was kept of its says forgotten.
pub async fn seals_transcripts(db: &crate::db::Db, tenant: &str, node: &str, on: bool) -> sqlx::Result<()> {
    let key = (tenant.to_string(), node.to_string());
    {
        let mut set = SEALING_TRANSCRIPTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if on {
            set.insert(key);
        } else {
            set.remove(&key);
            return Ok(());
        }
    }
    sqlx::query("DELETE FROM named_says WHERE tenant = ? AND node = ?").bind(tenant).bind(node).execute(db).await?;
    Ok(())
}

fn transcripts_sealed(tenant: &str, node: &str) -> bool {
    SEALING_TRANSCRIPTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains(&(tenant.to_string(), node.to_string()))
}

/// How long a named say is remembered for its timeline.
const NAMED_KEEP_MS: i64 = 30 * 24 * 3600 * 1000;

/// Record a say whose speaker was named, with the whole text typed, so its timeline item can name them.
async fn record_named(
    app: &App,
    tenant: &str,
    node: &str,
    person: &str,
    s: &Speaker,
    text: &str,
) -> Result<(), RpcError> {
    // A node that seals its transcripts names speakers itself (sc-10441): nothing of what was said is kept here.
    if transcripts_sealed(tenant, node) {
        return Ok(());
    }
    let now = crate::db::now_ms();
    sqlx::query("DELETE FROM named_says WHERE at < ?")
        .bind(now - NAMED_KEEP_MS)
        .execute(&app.db)
        .await
        .map_err(RpcError::internal)?;
    sqlx::query("INSERT INTO named_says (tenant, node, text, person, name, via, at) VALUES (?, ?, ?, ?, ?, ?, ?)")
        .bind(tenant)
        .bind(node)
        .bind(text)
        .bind(person)
        .bind(&s.name)
        .bind(&s.via)
        .bind(now)
        .execute(&app.db)
        .await
        .map_err(RpcError::internal)?;
    Ok(())
}

/// The speaker of a `user` timeline item from a session on `node`: `{person, name, via, line}` only when its text is
/// a say the control plane named ([`record_named`]): the whole text, or that text with what the harness adds after it
/// (a picture's path). A line that merely looks like one, typed at the terminal, names nobody.
pub async fn speaker_of(app: &App, tenant: &str, node: &str, text: &str) -> Option<serde_json::Value> {
    if !text.starts_with("From ") {
        return None;
    }
    let rows: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT text, person, name, via FROM named_says WHERE tenant = ? AND node = ? ORDER BY at DESC LIMIT 2000",
    )
    .bind(tenant)
    .bind(node)
    .fetch_all(&app.db)
    .await
    .ok()?;
    rows.into_iter().find(|(said, ..)| text == said || text.starts_with(&format!("{said}\n"))).map(
        |(_, person, name, via)| {
            let line = match via.is_empty() {
                true => format!("From {name}:"),
                false => format!("From {name} ({via}):"),
            };
            serde_json::json!({"person": person, "name": name, "via": (!via.is_empty()).then_some(via), "line": line})
        },
    )
}

/// Why the session `name` (its ID, else a running session's tab) among a node's `sessions` can't take pictures with
/// a say, if it can't: its node says so in `meta.capabilities`. None when no such session is reported.
fn no_pictures(sessions: &[serde_json::Value], name: &str) -> Option<String> {
    let by_id = sessions.iter().find(|s| s["sessionId"].as_str() == Some(name));
    let s =
        by_id.or_else(|| sessions.iter().find(|s| s["ended"].is_null() && s["meta"]["tab"].as_str() == Some(name)))?;
    let caps = &s["meta"]["capabilities"];
    if caps["say"]["pictures"].is_object() {
        return None;
    }
    let harness = s["meta"]["harness"].as_str().unwrap_or("an agent");
    Some(format!("runs {harness}, which doesn't take pictures"))
}

/// Why the session `name` among a node's `sessions` can't take files with a say, if it can't (as [`no_pictures`]),
/// and unlike pictures a session the node hasn't reported too: a node from before files would drop them unread.
fn no_files(sessions: &[serde_json::Value], name: &str) -> Option<String> {
    let by_id = sessions.iter().find(|s| s["sessionId"].as_str() == Some(name));
    let Some(s) =
        by_id.or_else(|| sessions.iter().find(|s| s["ended"].is_null() && s["meta"]["tab"].as_str() == Some(name)))
    else {
        return Some("is a session its node hasn't reported yet, so it can't be sent files".into());
    };
    if s["meta"]["capabilities"]["say"]["files"].is_object() {
        return None;
    }
    let harness = s["meta"]["harness"].as_str().unwrap_or("an agent");
    Some(format!("runs {harness}, which doesn't take files"))
}

/// Each file of a say as `(safe name, bytes)`, or why they can't be sent: at most [`l::SAY_FILES_MAX`], each within
/// [`l::SAY_FILE_MAX`], named safely ([`l::file_name`], which replaces what the sender called it). Any kind of file.
pub(crate) fn say_files(files: &mut [l::SayFile]) -> Result<Vec<(String, usize)>, String> {
    use base64::Engine;
    if files.len() > l::SAY_FILES_MAX {
        return Err(format!("at most {} files with one message", l::SAY_FILES_MAX));
    }
    let mut out = Vec::new();
    for (n, file) in files.iter_mut().enumerate() {
        if file.data.len() > l::SAY_FILE_MAX.div_ceil(3) * 4 + 4 {
            return Err(format!("file {} is over {} MB", n + 1, l::SAY_FILE_MAX >> 20));
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&file.data)
            .map_err(|_| format!("file {} isn't base64", n + 1))?;
        if bytes.len() > l::SAY_FILE_MAX {
            return Err(format!("file {} is over {} MB", n + 1, l::SAY_FILE_MAX >> 20));
        }
        file.name = l::file_name(&file.name).ok_or_else(|| format!("file {} needs a name", n + 1))?;
        out.push((file.name.clone(), bytes.len()));
    }
    Ok(out)
}

/// Each picture of a say as `(type, bytes)`, or why they can't be sent: at most [`l::SAY_IMAGES_MAX`], each a PNG or
/// a JPEG by its first bytes, within the sizes the link carries. What the sender called each (`media_type`) is
/// replaced by what it is, so nothing unchecked reaches the node.
pub(crate) fn say_images(images: &mut [l::SayImage]) -> Result<Vec<(&'static str, usize)>, String> {
    use base64::Engine;
    if images.len() > l::SAY_IMAGES_MAX {
        return Err(format!("at most {} pictures with one message", l::SAY_IMAGES_MAX));
    }
    let mut out = Vec::new();
    for (n, image) in images.iter_mut().enumerate() {
        // Before decoding: a string this long can't be a picture that fits.
        if image.data.len() > l::SAY_IMAGE_MAX / 3 * 4 + 4 {
            return Err(format!("picture {} is over {} MB", n + 1, l::SAY_IMAGE_MAX >> 20));
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&image.data)
            .map_err(|_| format!("picture {} isn't base64", n + 1))?;
        if bytes.len() > l::SAY_IMAGE_MAX {
            return Err(format!("picture {} is over {} MB", n + 1, l::SAY_IMAGE_MAX >> 20));
        }
        let kind = l::image_type(&bytes)
            .filter(|kind| matches!(*kind, "png" | "jpeg"))
            .ok_or_else(|| format!("picture {} isn't a PNG or a JPEG", n + 1))?;
        image.media_type = format!("image/{kind}");
        out.push((kind, bytes.len()));
    }
    if out.iter().map(|(_, n)| n).sum::<usize>() > l::SAY_IMAGES_TOTAL_MAX {
        return Err(format!("the pictures of one message come to over {} MB", l::SAY_IMAGES_TOTAL_MAX >> 20));
    }
    Ok(out)
}

/// A signed-in person stops a session's turn, as their Esc in it would (`POST /v1/sessions/interrupt`): checked as
/// their `attach` on it, rate-limited and audited as them. The node presses Esc only while the session is working,
/// with no prompt or menu showing and nothing typed, and answers once it's idle (`stopped`) or after a few seconds
/// (`interrupted`), so a message the person has waiting can be said straight after.
pub async fn interrupt_as_person(app: &App, tenant: &str, person: &str, to: &str) -> Result<l::SessionActed, RpcError> {
    let (session, node) =
        split_target(to).ok_or_else(|| RpcError::invalid_params(format!("{to} isn't <tab>@<node>")))?;
    act_as(app, tenant, person, session, node, l::SessionAction::Interrupt, None, true).await
}

/// A signed-in person has a working session read its queued messages now (`POST /v1/sessions/send-now`), as Claude
/// Code's send-now key: checked as their `attach`, rate-limited and audited as them.
pub async fn send_now_as_person(app: &App, tenant: &str, person: &str, to: &str) -> Result<l::SessionActed, RpcError> {
    let (session, node) =
        split_target(to).ok_or_else(|| RpcError::invalid_params(format!("{to} isn't <tab>@<node>")))?;
    act_as(app, tenant, person, session, node, l::SessionAction::SendNow, None, true).await
}

/// A person takes back what their say left in a session's input box (`POST /v1/sessions/withdraw`): checked as their
/// `attach` on it, and audited as them.
pub async fn withdraw_as_person(
    app: &App,
    tenant: &str,
    person: &str,
    to: &str,
    id: &str,
) -> Result<l::SessionActed, RpcError> {
    let (session, node) =
        split_target(to).ok_or_else(|| RpcError::invalid_params(format!("{to} isn't <tab>@<node>")))?;
    act_as(app, tenant, person, session, node, l::SessionAction::Withdraw { id: id.to_string() }, None, true).await
}

/// A person empties a session's input line of text Fleetlayer didn't type there, which blocks their messages
/// (`POST /v1/sessions/clear-input`): checked as their `attach` on it, and audited as them.
pub async fn clear_input_as_person(
    app: &App,
    tenant: &str,
    person: &str,
    to: &str,
) -> Result<l::SessionActed, RpcError> {
    let (session, node) =
        split_target(to).ok_or_else(|| RpcError::invalid_params(format!("{to} isn't <tab>@<node>")))?;
    act_as(app, tenant, person, session, node, l::SessionAction::ClearInput, None, true).await
}

/// A person sends what their say left in a session's input box as it is, pressing Enter there (`POST
/// /v1/sessions/send-anyway`): checked as their `attach` on it, and audited as them.
pub async fn send_left_as_person(
    app: &App,
    tenant: &str,
    person: &str,
    to: &str,
    id: &str,
) -> Result<l::SessionActed, RpcError> {
    let (session, node) =
        split_target(to).ok_or_else(|| RpcError::invalid_params(format!("{to} isn't <tab>@<node>")))?;
    act_as(app, tenant, person, session, node, l::SessionAction::SendLeft { id: id.to_string() }, None, true).await
}

/// A person answers a session's blocked prompt from their own device (`POST /v1/sessions/answer`): checked as their
/// `answer` on it, and audited as them with what they picked.
pub async fn answer_as_person(
    app: &App,
    tenant: &str,
    person: &str,
    to: &str,
    prompt: String,
    answers: Vec<fleetlayer_protocol::ext::PromptAnswer>,
) -> Result<l::SessionActed, RpcError> {
    let (session, node) =
        split_target(to).ok_or_else(|| RpcError::invalid_params(format!("{to} isn't <tab>@<node>")))?;
    act_as(app, tenant, person, session, node, l::SessionAction::Answer { prompt, answers }, None, true).await
}

/// A signed-in person's action on `to` (`<tab or session ID>@<node>`), through one of the control plane's own routes:
/// a form's answer (`crate::forms`).
pub async fn act_as_person(
    app: &App,
    tenant: &str,
    person: &str,
    to: &str,
    action: l::SessionAction,
) -> Result<l::SessionActed, RpcError> {
    let (session, node) =
        split_target(to).ok_or_else(|| RpcError::invalid_params(format!("{to} isn't <tab>@<node>")))?;
    act_as(app, tenant, person, session, node, action, None, true).await
}

/// An answer typed in a session's terminal (`link/form_answer`, sc-10596): taken as a message from `caller` would be,
/// checked as its `message` on the asking session, and named as from that terminal for `person` (the node's owner).
/// A plain question's answer isn't a security event (Nathan, 7 Dec 2026): the agent asking could skip the question
/// anyway. Anything that needs the person's own word is an approval, which no terminal gives.
pub async fn answer_from_terminal(
    app: &App,
    tenant: &str,
    caller: &str,
    to: &str,
    action: l::SessionAction,
) -> Result<l::SessionActed, RpcError> {
    let (session, node) =
        split_target(to).ok_or_else(|| RpcError::invalid_params(format!("{to} isn't <tab>@<node>")))?;
    let target = format!("{session}@{node}");
    crate::authz::act_rate(app, caller, &target)?;
    crate::authz::check_why(app, tenant, caller, "message", &target, None).await?;
    let l::SessionAction::FormAnswer { form_id, version, answers, dismiss, .. } = &action else {
        return Err(RpcError::invalid_params("only a form's answer comes from a terminal this way"));
    };
    let t = if *dismiss {
        format!("dismiss form {form_id} from {caller}'s terminal")
    } else {
        format!(
            "answer form {form_id} (version {version}) from {caller}'s terminal with {}",
            serde_json::to_string(answers).unwrap_or_default()
        )
    };
    let record = |reason: String| crate::audit::Entry {
        decision: "allowed".into(),
        subject: caller.into(),
        verb: "answer".into(),
        target: target.clone(),
        reason,
    };
    app.audit.record(&app.db, tenant, record(format!("typing: {t}"))).await.map_err(|e| {
        tracing::error!("the audit log can't be written, so no answer goes to {target}: {e}");
        RpcError::refused("the control plane's audit log can't be written now, so nothing was answered")
    })?;
    let result = serve_act(app, tenant, caller, session, node, action).await;
    let reason = match &result {
        Ok(_) => format!("carried out: {t}"),
        Err(e) => format!("failed: {t}: {}", e.message),
    };
    if let Err(e) = app.audit.record(&app.db, tenant, record(reason)).await {
        tracing::error!("recording a terminal's answer in the audit log: {e}");
    }
    result
}

/// `person`: the caller is a signed-in person, through one of the control plane's own routes (never a name a node
/// or a service gave).
async fn act_as(
    app: &App,
    tenant: &str,
    caller: &str,
    session: &str,
    node: &str,
    action: l::SessionAction,
    why: Option<&str>,
    person: bool,
) -> Result<l::SessionActed, RpcError> {
    act_as_with(app, tenant, caller, session, node, action, why, person, None).await
}

/// [`act_as`], with `grant`: why a person's say is allowed though their own access isn't enough (a share's
/// `chat_opens`), in place of the access check and recorded with what's typed.
async fn act_as_with(
    app: &App,
    tenant: &str,
    caller: &str,
    session: &str,
    node: &str,
    mut action: l::SessionAction,
    why: Option<&str>,
    person: bool,
    grant: Option<String>,
) -> Result<l::SessionActed, RpcError> {
    // Who said it is the plane's word for this person alone (`say_as_person_via`), never a node's.
    if let l::SessionAction::Say { speaker, .. } = &mut action
        && (!person || speaker.as_ref().is_some_and(|s| s.person != caller))
    {
        *speaker = None;
    }
    // A form's answer is a person's, named by the plane from their sign-in: never an agent's, a node's or a service's,
    // whatever `by` it sends (sc-10149).
    if matches!(action, l::SessionAction::FormAnswer { .. }) && !person {
        return Err(RpcError::refused(
            "only a signed-in person can answer a question (POST /v1/sessions/form-answer): it's theirs to answer",
        ));
    }
    let target = format!("{session}@{node}");
    let verb = if person { action.person_verb() } else { action.verb() };
    crate::authz::act_rate(app, caller, &target)?;
    let mut grant = grant;
    // The session a share opened this for: what the node is asked to act on.
    let mut shared_id: Option<String> = None;
    match &action {
        // An approval for a command holds for that command only (`for: once` by default): the person sees which.
        l::SessionAction::Command { command } if !person => {
            let detail = format!("type {command} into {target}");
            check_bound(app, tenant, caller, "command", &target, command, &detail, why).await?
        }
        // An agent's or a service's press, each asked for by default with the session named.
        l::SessionAction::Interrupt | l::SessionAction::SendNow if !person => {
            let (key, detail) = match action {
                l::SessionAction::Interrupt => ("esc", format!("press Esc in {target} to stop its turn")),
                _ => ("send-now", format!("press send now in {target}")),
            };
            check_bound(app, tenant, caller, verb, &target, key, &detail, why).await?
        }
        l::SessionAction::Say { .. } if grant.is_some() => {}
        // A session share (sc-9038) opens a person's say and answer, never a press: Esc and send-now are decided with
        // shares left out, so only the person's own access lets them.
        // Nor a model change or a slash command of the person's (`/clear` ends the conversation a share is for). An
        // agent's or a service's model change is their `close` on it, as a restart is (Nathan, 7 Dec 2026: other agents
        // need to move sessions between models too).
        l::SessionAction::Interrupt
        | l::SessionAction::SendNow
        | l::SessionAction::SetModel { .. }
        | l::SessionAction::Command { .. } => {
            crate::shares::without(crate::authz::check_why(app, tenant, caller, verb, &target, why)).await?
        }
        // A person's say or answer: when a share is what allowed it, the decision says which, and what's typed is
        // recorded with it.
        _ if person => {
            let names = crate::authz::session_names(app, tenant, &target).await;
            let decided = crate::authz::check_names(app, tenant, caller, verb, &names, None, why);
            let out = crate::shares::addressing(&target, decided).await?;
            if let Some(e) = out.refusal {
                return Err(e);
            }
            if grant.is_none() {
                grant = out.because.iter().find(|b| crate::shares::is_share_reason(b)).cloned();
                // The node acts on exactly the shared session, by its ID: never a newer one in the same tab that the
                // control plane hasn't heard of yet (the node refuses when that session isn't running).
                shared_id = crate::shares::shared_session(app, tenant, &out.because).await;
            }
        }
        _ => crate::authz::check_why(app, tenant, caller, verb, &target, why).await?,
    }
    // A say's pictures and files, looked at only now: the person may say this here and is within their rate.
    let mut pictures = Vec::new();
    let mut sent_files = Vec::new();
    if let l::SessionAction::Say { images, files, .. } = &mut action
        && !(images.is_empty() && files.is_empty())
    {
        pictures = say_images(images).map_err(RpcError::invalid_params)?;
        sent_files = say_files(files).map_err(RpcError::invalid_params)?;
        let total = pictures.iter().map(|(_, n)| n).sum::<usize>() + sent_files.iter().map(|(_, n)| n).sum::<usize>();
        if total > l::SAY_IMAGES_TOTAL_MAX {
            return Err(RpcError::invalid_params(format!(
                "the pictures and files of one message come to over {} MB",
                l::SAY_IMAGES_TOTAL_MAX >> 20
            )));
        }
        // Only to a session that takes them, as its node says (`meta.capabilities.say.pictures`): one that doesn't
        // would get the text with the pictures dropped. A failed lookup is a refusal too (nothing was typed, so the
        // message can go again); a session the node hasn't reported is left to the node, which checks the same.
        let sessions = crate::db::node_sessions(&app.db, tenant, node).await.map_err(|e| {
            tracing::error!("reading node {node}'s sessions before sending it pictures: {e}");
            RpcError::refused("the control plane can't check that session now: nothing was sent, try again")
        })?;
        let why = if pictures.is_empty() { None } else { no_pictures(&sessions, session) };
        let why = why.or_else(|| if sent_files.is_empty() { None } else { no_files(&sessions, session) });
        if let Some(why) = why {
            return Err(RpcError::refused(format!("{session}@{node} {why}, so nothing was sent")));
        }
    }
    let typed = match &action {
        l::SessionAction::Close { .. } => None,
        l::SessionAction::Answer { prompt, answers } => {
            Some(format!("answer prompt {prompt} with {}", serde_json::to_string(answers).unwrap_or_default()))
        }
        l::SessionAction::Command { command } => Some(format!("type {command}")),
        l::SessionAction::Say { sealed: Some(sealed), .. } => {
            Some(format!("say a sealed message ({} bytes sealed to the node)", sealed.len()))
        }
        l::SessionAction::Say { text, .. } => {
            let said = format!("say {}", serde_json::to_string(text).unwrap_or_default());
            // Which pictures went with it, never their bytes.
            let mut with: Vec<String> = pictures.iter().map(|(kind, n)| format!("{kind} {n} bytes")).collect();
            with.extend(
                sent_files
                    .iter()
                    .map(|(name, n)| format!("file {} {n} bytes", serde_json::to_string(name).unwrap_or_default())),
            );
            Some(if with.is_empty() { said } else { format!("{said} with {}", with.join(", ")) })
        }
        l::SessionAction::Interrupt => Some("press Esc to interrupt it".to_string()),
        l::SessionAction::SendNow => Some("press send now".to_string()),
        l::SessionAction::Withdraw { .. } => Some("take back what a say left in its input box".to_string()),
        l::SessionAction::ClearInput => Some("clear its input line".to_string()),
        l::SessionAction::SetModel { model } => {
            let model: String = model.chars().filter(|c| !c.is_control()).take(80).collect();
            Some(format!("open its model menu and choose {model} for this session"))
        }
        l::SessionAction::SendLeft { .. } => {
            Some("press Enter on what a say left in its input box (send anyway)".to_string())
        }
        // What the restarted session may be told, as its asker's message: on record like anything typed.
        l::SessionAction::Restart { reason: Some(r), .. } => Some(format!("restart it, telling it why: {r}")),
        l::SessionAction::Restart { .. } => None,
        l::SessionAction::FormAnswer { form_id, dismiss: true, .. } => Some(format!("dismiss form {form_id}")),
        l::SessionAction::FormAnswer { form_id, version, answers, .. } => Some(format!(
            "answer form {form_id} (version {version}) with {}",
            serde_json::to_string(answers).unwrap_or_default()
        )),
    };
    // What's about to be typed is on record before the node types it, so a node that fails halfway leaves a trace.
    let record = |reason: String| crate::audit::Entry {
        decision: "allowed".into(),
        subject: caller.into(),
        verb: verb.into(),
        target: target.clone(),
        reason,
    };
    if let Some(t) = &typed {
        let reason = match &grant {
            Some(g) => format!("typing: {t}; allowed {g}"),
            None => format!("typing: {t}"),
        };
        app.audit.record(&app.db, tenant, record(reason)).await.map_err(|e| {
            tracing::error!("the audit log can't be written, so nothing is typed into {target}: {e}");
            RpcError::refused("the control plane's audit log can't be written now, so nothing is typed")
        })?;
    }
    // Only a node that knows how: an older one would refuse the action it can't read.
    if matches!(action, l::SessionAction::Restart { .. }) {
        let contracts = app.links.contracts.lock().await;
        if !contracts
            .get(&(tenant.to_string(), node.to_string()))
            .is_some_and(|c| c.capabilities.iter().any(|c| c == "restart"))
        {
            return Err(RpcError::refused(format!(
                "{node} runs a Fleetlayer that can't restart sessions for a caller elsewhere: upgrade it, or run fleetlayer session restart there"
            )));
        }
    }
    if matches!(action, l::SessionAction::SetModel { .. }) {
        let contracts = app.links.contracts.lock().await;
        if !contracts
            .get(&(tenant.to_string(), node.to_string()))
            .is_some_and(|c| c.capabilities.iter().any(|c| c == "set-model"))
        {
            return Err(RpcError::refused(format!(
                "{node} runs a Fleetlayer that can't change a running session's model: upgrade it"
            )));
        }
    }
    let press = matches!(action, l::SessionAction::Interrupt | l::SessionAction::SendNow);
    let closing = matches!(action, l::SessionAction::Close { .. });
    // Moved, not copied: a say's pictures are megabytes.
    let mut result = serve_act(app, tenant, caller, shared_id.as_deref().unwrap_or(session), node, action).await;
    // Closing a session doesn't end the subscriptions that start it: whoever closed it is told, with how to stop them.
    if closing && let Ok(acted) = &mut result {
        let name = acted.tab.clone().unwrap_or_else(|| session.to_string());
        acted.note = crate::starts::close_note(app, tenant, &format!("{name}@{node}")).await;
    }
    // A refusal that typed nothing doesn't count against a say or a command, so a person can try again; a refused
    // press does, so a loop of them stays under the limit (each writes audit rows).
    if !press && result.as_ref().is_err_and(|e| e.code == fleetlayer_protocol::rpc::code::BUSY) {
        crate::authz::act_unrate(app, caller, &target);
    }
    if let Some(t) = typed {
        let reason = match &result {
            Ok(_) => format!("carried out: {t}"),
            Err(e) => format!("failed: {t}: {}", e.message),
        };
        if let Err(e) = app.audit.record(&app.db, tenant, record(reason)).await {
            tracing::error!("recording what was typed into a session in the audit log: {e}");
        }
    }
    result
}

/// `verb` on `target` for `caller`, decided with `bound` (a command, the key pressed) as what an approval is bound to,
/// and `detail` as what the person is shown.
async fn check_bound(
    app: &App,
    tenant: &str,
    caller: &str,
    verb: &str,
    target: &str,
    bound: &str,
    detail: &str,
    why: Option<&str>,
) -> Result<(), RpcError> {
    check_bound_with(app, tenant, caller, verb, target, bound, detail, why, false).await
}

/// [`check_bound`], always asked whatever the policy says: a strong approval of exactly this `bound` (a browser view,
/// sc-9817), that the person gives on their own device.
pub(crate) async fn check_bound_asking(
    app: &App,
    tenant: &str,
    caller: &str,
    verb: &str,
    target: &str,
    bound: &str,
    detail: &str,
) -> Result<(), RpcError> {
    check_bound_with(app, tenant, caller, verb, target, bound, detail, None, true).await
}

async fn check_bound_with(
    app: &App,
    tenant: &str,
    caller: &str,
    verb: &str,
    target: &str,
    bound: &str,
    detail: &str,
    why: Option<&str>,
    always_ask: bool,
) -> Result<(), RpcError> {
    // A deny written for one of the session's other names (its ID, a tab it had) refuses it too; the rest is decided
    // under its canonical name.
    let names = crate::authz::session_names(app, tenant, target).await;
    crate::authz::check_other_names(app, tenant, caller, verb, &names).await?;
    let canonical = names.first().map(String::as_str).unwrap_or(target);
    let call = crate::authz::CallContext {
        args_hash: bound,
        detail: Some(detail),
        audit: Some(detail),
        always_ask,
        once: always_ask,
        // What a person always asks for themselves (a takeover) they approve themselves (sc-10109).
        owner: always_ask.then_some(caller),
    };
    let out = crate::authz::check_call(app, tenant, caller, verb, canonical, call, why).await?;
    if let Some(e) = out.refusal {
        return Err(e);
    }
    let mut to_spend = out.to_spend;
    to_spend.sort();
    to_spend.dedup();
    if !crate::approvals::spend_all(&app.db, tenant, &to_spend).await.map_err(RpcError::internal)? {
        return Err(RpcError::refused("that approval was used just now: ask again"));
    }
    Ok(())
}

/// Interrupt the turn of a session paused for usage that's still working past its time (`pausing.rs`): the control
/// plane's own act, under the person's `usage.pause.interrupt_after` setting.
pub async fn interrupt_for_usage(
    app: &App,
    tenant: &str,
    node: &str,
    session: &str,
) -> Result<l::SessionActed, RpcError> {
    let e = crate::audit::Entry {
        decision: "allowed".into(),
        subject: "fleetlayer usage check".into(),
        verb: "interrupt".into(),
        target: format!("{session}@{node}"),
        reason: "paused for usage and still working past usage.pause.interrupt_after".into(),
    };
    let _ = app.audit.record(&app.db, tenant, e).await;
    serve_act(app, tenant, "usage-check@control", session, node, l::SessionAction::Interrupt).await
}

async fn serve_act(
    app: &App,
    tenant: &str,
    caller: &str,
    session: &str,
    node: &str,
    action: l::SessionAction,
) -> Result<l::SessionActed, RpcError> {
    let server =
        app.links.peer(tenant, node).await.ok_or_else(|| RpcError::not_here(format!("node {node} is offline")))?;
    let serve = l::SessionActServe { session: session.into(), action, caller: caller.into() };

    server.request_within(l::method::SESSION_ACT_SERVE, &serve, Duration::from_secs(35)).await
}

/// Part of a session's transcript on another node, for a caller on `from_node`, after `read` on `<session>@<node>`.
/// The control plane passes the bytes on and keeps none of them.
pub async fn read_transcript(
    app: &App,
    tenant: &str,
    from_node: &str,
    mut r: l::TranscriptRead,
) -> Result<l::TranscriptChunk, RpcError> {
    if r.range.image.is_some() {
        return Err(RpcError::invalid_params("an image is read by a person's device, not through a transcript read"));
    }
    let caller = format!("{}@{from_node}", r.caller);
    if let Some(person) = r.for_person.take() {
        let who = acting_for(app, tenant, &caller, &person).await?;
        let to = format!("{}@{}", r.session, r.node);
        return read_transcript_for(app, tenant, &who, &to, r.range, PersonVia::Plugin(&caller)).await;
    }
    let sealed = unseal_target(app, tenant, &caller, &r.node, &mut r.session, r.address.as_ref()).await?;
    let target = format!("{}@{}", r.session, r.node);
    // Read through a share: the node reads exactly the shared session, by its ID.
    let shared =
        match crate::authz::check_why_shared(app, tenant, &caller, "read", &target, r.justification.as_deref()).await {
            Err(e) if sealed => return Err(masked(app, tenant, &caller, &r.node, &r.session, e).await),
            out => out?,
        };
    let server = app
        .links
        .peer(tenant, &r.node)
        .await
        .ok_or_else(|| RpcError::not_here(format!("node {} is offline", r.node)))?;
    let serve = l::TranscriptServe {
        shared: shared.is_some(),
        session: shared.unwrap_or(r.session),
        range: r.range,
        caller,
        reader: None,
        delegate: false,
    };
    server.request_within(l::method::TRANSCRIPT_SERVE, &serve, Duration::from_secs(40)).await
}

/// A node gets up to two and a half minutes to start a session; this is a little more.
const START_TIMEOUT: Duration = Duration::from_secs(160);

/// A message from a session (or plugin) on `from_node` to a session on another node, in parts: the receiving node
/// builds its text.
pub async fn send(app: &App, tenant: &str, from_node: &str, mut s: SendRequest) -> Result<Delivered, RpcError> {
    // When the sending node stops waiting, less the way back: every step here, the target's node included, fits in it.
    let deadline = tokio::time::Instant::now()
        + s.deadline_ms.map_or(SEND_TIMEOUT, Duration::from_millis).saturating_sub(HOP_MARGIN);
    // The sender's names are shown to the recipient as Fleetlayer's own words: one line each, of a sane length
    // (sc-9161).
    use fleetlayer_protocol::ext::check_name;
    check_name("the sender's label", &s.from.label).map_err(RpcError::invalid_params)?;
    crate::pausing::sender_subkind(s.subkind.as_deref())?;
    if let Some(n) = &s.from.name {
        check_name("the sender's name", n).map_err(RpcError::invalid_params)?;
        // The link refuses such a `caller`, but a message names its sender here: never a person, a team or a role,
        // and a session's never a plugin (an older node names a session by a tab anyone could rename).
        let posing = crate::authz::reserved_caller(n)
            || (s.from.session_id.is_some() && fleetlayer_protocol::ext::reserved_tab(n));
        if posing {
            return Err(RpcError::refused(format!(
                "a session named {n:?} can't send through the control plane: rename its tab (names starting person:, \
                 team:, role:, group:, service:, owned-by: or plugin: aren't a session's)"
            )));
        }
    }
    let from = format!("{}@{from_node}", s.from.name.as_deref().unwrap_or("-"));
    // A sealed address (sc-9581): the target node says which of its sessions it names, and from here on it's a
    // message to that session's ID. This plane never reads the name.
    if let Some(address) = s.address.clone() {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        s.to = tokio::time::timeout(left, resolve_for(app, tenant, &from, &s.to, &address, "message"))
            .await
            .map_err(|_| too_late())??;
    }
    // `<tab>@<node>@<peer>`: an agent of a connected fleet (sc-8088). It never touches the local message log.
    if let Some((peer, remote)) = crate::peer_msgs::peer_target(app, tenant, &s.to).await {
        // No node of this fleet checks what leaves it: a rule for single sessions is decided here, strictly (sc-10590).
        crate::session_rules::decided_here(app, tenant, &from, &s.to).await?;
        return crate::peer_msgs::send(app, tenant, from_node, &from, s, peer, remote, deadline).await;
    }
    if !s.to.contains('@') {
        s.to = resolve_anywhere(app, tenant, &from, from_node, &s.to).await?;
    }
    if let Err(e) = crate::authz::check_why(app, tenant, &from, "message", &s.to, s.justification.as_deref()).await {
        // By sealed address, a session the policy denies looks like one that isn't there (see `resolve_for`).
        if s.address.is_some() && e.code == fleetlayer_protocol::rpc::code::REFUSED {
            let names = crate::authz::session_names(app, tenant, &s.to).await;
            if !crate::authz::may_names(app, tenant, &from, "message", &names, false).await {
                return Err(not_yours(&from, s.to.rsplit_once('@').map_or("", |(_, n)| n), "message"));
            }
        }
        return Err(e);
    }
    // Rules for single sessions the plane read by their nodes go with it, for the target's node to check (sc-10590).
    let rules = crate::session_rules::for_message(app, tenant, &from, &s.to).await?;
    // A node hosting an agent that talks to other fleets writes only to sessions an admin paired it with, and what it
    // writes is outside data: it may be passing on another fleet's words.
    let from_opened = crate::peer_msgs::contained_local(&app.db, tenant, &from, &s.to).await?;
    crate::authz::within_limits(app, tenant, &from, &s.to).await?;
    // A message from an agent that reads untrusted input is itself outside data, and so is one typed into a session on
    // the tenant's own node by an agent that isn't the tenant's (it would steer a session that reaches everything).
    let by_policy = crate::authz::untrusted(app, tenant, &from).await;
    let to_tenant = crate::authz::outside_to_tenant(app, tenant, &from, &s.to).await;
    // A team's session writing into one person's own: anyone in the team may have steered it (sc-10256).
    let from_team = !to_tenant && crate::authz::team_to_person(app, tenant, &from, &s.to).await;
    // The sending node already marked text its sender called outside data; the policy's mark is added here.
    let untrusted = by_policy || to_tenant || from_team || s.untrusted || from_opened;
    let mut sender = From { node: Some(from_node.into()), ..s.from };
    if from_opened {
        sender.label = format!("{} (talks to other fleets)", sender.label);
    } else if by_policy {
        sender.label = format!("{} (reads untrusted input)", sender.label);
    } else if to_tenant {
        sender.label = format!("{} (not one of the tenant's own agents)", sender.label);
    } else if from_team {
        sender.label = format!("{}{TEAM_MARK}", sender.label);
    }
    // too little left to hand it over before the sender stops waiting: refused for certain, never sent on with nothing
    let left = deadline.saturating_duration_since(tokio::time::Instant::now());
    if left < Duration::from_secs(2) {
        return Err(too_late());
    }
    let d = DeliverRequest {
        name: String::new(),
        delivery_id: s.delivery_id,
        deadline_ms: Some(left.as_millis() as u64),
        kind: DeliveryKind::Message,
        subkind: s.subkind,
        untrusted,
        from: sender,
        text: s.text,
        outside_data: s.untrusted || from_opened,
        untrusted_sender: by_policy || to_tenant || from_team,
        queue: s.queue,
        repeat_key: s.repeat_key,
        outside_token: None,
        address: s.address,
        usage_notice: false,
        child_last: None,
        session_rules: None,
    };
    crate::session_rules::deliver(app, tenant, &from, &s.to, d, rules).await
}

/// Delivered, or the node said it may have been (`data.mayHaveArrived`). An answer that didn't come (a timeout, a
/// closed link) isn't counted: the retry carries the same delivery ID, so the node answers it as delivered, or as
/// maybe, and never delivers it twice.
fn delivered_or_maybe(r: &Result<Delivered, RpcError>) -> bool {
    match r {
        Ok(_) => true,
        Err(e) => e.data.as_ref().is_some_and(|d| d["mayHaveArrived"] == true),
    }
}

/// A message the control plane couldn't pass on before its sender stops waiting: not delivered, for certain.
fn too_late() -> RpcError {
    RpcError::not_here("the message couldn't reach its session before its sender stops waiting, so it wasn't delivered")
}

/// A service sends to a session, as `service:<name>` (a `send` token): decided by the policy, audited and rate-limited
/// like any message, from the service's own name (or `label`), marked untrusted only if the policy says so.
pub async fn send_as_service(
    app: &App,
    tenant: &str,
    service: &str,
    to: &str,
    text: String,
    label: Option<String>,
    subkind: Option<String>,
) -> Result<Delivered, RpcError> {
    let from = format!("service:{service}");
    crate::pausing::sender_subkind(subkind.as_deref())?;
    if split_target(to).is_none() {
        return Err(RpcError::invalid_params(format!("{to} isn't <tab>@<node>")));
    }
    crate::authz::check_why(app, tenant, &from, "message", to, None).await?;
    let rules = crate::session_rules::for_message(app, tenant, &from, to).await?;
    crate::authz::within_limits(app, tenant, &from, to).await?;
    let by_policy = crate::authz::untrusted(app, tenant, &from).await;
    let untrusted = by_policy || crate::authz::outside_to_tenant(app, tenant, &from, to).await;
    let label = label.map(|l| l.trim().chars().take(60).collect::<String>()).filter(|l| !l.is_empty());
    let mut sender =
        From { label: label.unwrap_or_else(|| service.to_string()), name: Some(from.clone()), ..Default::default() };
    if by_policy {
        sender.label = format!("{} (reads untrusted input)", sender.label);
    } else if untrusted {
        sender.label = format!("{} (not one of the tenant's own agents)", sender.label);
    }
    let d = DeliverRequest {
        name: String::new(),
        delivery_id: format!("{from}-{}", jiff::Timestamp::now().as_millisecond()),
        deadline_ms: None,
        kind: DeliveryKind::Message,
        subkind,
        untrusted,
        from: sender,
        text,
        outside_data: false,
        untrusted_sender: untrusted,
        queue: false,
        repeat_key: None,
        outside_token: None,
        address: None,
        usage_notice: false,
        child_last: None,
        session_rules: None,
    };
    crate::session_rules::deliver(app, tenant, &from, to, d, rules).await
}

/// A refusal's event line in a person's words (the copy deck's `refusal.event`): "Refused: notes on laptop can't use
/// gpu on build". `what` is the policy verb, with why in brackets after it when a limit refused it ("message (rate
/// limit)").
fn refused_summary(from: &str, to: &str, what: &str) -> String {
    let (verb, why) = match what.split_once(" (") {
        Some((verb, why)) => (verb, format!(" ({why}")),
        None => (what, String::new()),
    };
    let who = fleetlayer_protocol::plain::principal(from);
    let line = fleetlayer_protocol::copy::refusal::event(
        &who,
        crate::authz::plain_verb(verb),
        &crate::authz::plain_target(to),
    );
    format!("{line}{why}")
}

/// Record a refusal as an `access.denied` event on the `access` channel: kept with the other events (`GET
/// /v1/events`), and delivered to whoever subscribes to the channel or is its fallback.
pub async fn denied(app: &App, tenant: &str, from: &str, to: &str, what: &str) {
    let e = Event {
        channel: "access".into(),
        kind: "access.denied".into(),
        subject: Some(format!("{from} -> {to}")),
        at: jiff::Timestamp::now(),
        dedupe_key: None,
        summary: refused_summary(from, to, what),
        body: serde_json::json!({"from": from, "to": to, "what": what}),
    };
    tracing::info!(from, to, what, "access denied");
    if let Err(e) = publish(app, tenant, e, "fleetlayer access control").await {
        tracing::warn!("recording a refusal: {e}");
    }
}

mod events;
mod lapses;
mod person_reads;
mod private_events;
pub use events::*;
pub use lapses::{RESUMED as SUBSCRIPTION_RESUMED, STOPPED as SUBSCRIPTION_STOPPED};
pub use person_reads::*;

#[cfg(test)]
mod model_tests;
#[cfg(test)]
mod tests;

#[cfg(test)]
mod refused_summary_tests {
    #[test]
    fn a_refusal_reads_in_words() {
        assert_eq!(
            super::refused_summary("notes@laptop", "gpu@build", "use_tool"),
            "Refused: notes on laptop can't use gpu on build"
        );
        assert_eq!(
            super::refused_summary("api@laptop", "web@spare", "message (rate limit)"),
            "Refused: api on laptop can't message web on spare (rate limit)"
        );
        assert_eq!(super::refused_summary("-@x", "-@y", "start"), "Refused: x can't start a session on y");
    }
}
