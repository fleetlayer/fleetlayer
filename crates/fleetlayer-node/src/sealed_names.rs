//! Sealed addresses (sc-9581, docs/envelopes.md): with the control plane's `sealed_names` on, a message to a session on
//! another node names it by a sealed address, not `<tab>@<node>`. The tab goes in an envelope (kind
//! `session.address`) sealed to the target node's key alone and signed with this node's sign key; the plane routes by
//! node, asks the target node to resolve the address (`link/resolve`), and goes on with the session ID it answers.
//! The address is tied to the one message it was sealed for (the sending session and the delivery ID), and the node
//! checks that when the message arrives, so an address can't be reused for another message or another session. It
//! doesn't stop a plane delivering by name without one: the plane's own notices still do that, and session lists still
//! carry names, until clear names are switched off (step 4 of sc-9581). The sender is sealed too: a session sends as
//! its session ID, with its name and label in the address, and the receiving node shows them once it has checked it.
//! A refusal names nothing: the plane passes it on, and must not read the name in it.
//!
//! The control plane chooses nothing here, as for sealed summaries ([`crate::sealed`]):
//!
//! - **Readers:** only the target node, by the key this node anchored at the sign-in service for it. A node whose keys
//!   aren't anchored here can't be addressed by a sealed name: the send is refused, never sent in the clear.
//! - **Senders:** a node resolves only addresses signed by itself or a node it trusts through its anchor, so the plane
//!   can't guess names by sealing them and asking.
//! - **Fresh:** an address older than [`MAX_AGE_MS`] isn't resolved.
//! - **The switch is one-way:** once the plane has said names are sealed, this node seals them from then on
//!   (`sealed-names` in its state folder); deleting the file is how a person turns it off here.

use fleetlayer_plane::envelope::{self, Envelope, Letter, Reader};
use fleetlayer_protocol::rpc::RpcError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;

use fleetlayer_protocol::link as l;

use crate::Node;

pub const KIND: &str = "session.address";

/// How old an address may be when it's resolved: a send asks at once.
pub const MAX_AGE_MS: i64 = 10 * 60 * 1000;

/// The largest sealed address opened, whole: a name, two IDs and a message's words ([`TEXT_MAX`]), sealed to one reader.
const MAX_SEALED: usize = 4 << 20;

/// The longest message sealed in its address (sc-10391): longer is refused, never sent in the clear.
pub const TEXT_MAX: usize = 2 << 20;

/// Inside a sealed address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    /// The session's name on the target node: its tab (or its session ID).
    pub to: String,
    /// The sending session's ID, which the message must come from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_session: Option<String>,
    /// The ID of the one delivery it was sealed for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<String>,
    /// What it's for when it isn't a message's or a request's address: `start` (a start's new tab, [`seal_start`]),
    /// `started` (that tab sealed back, [`seal_started`]) or `label` (a tool caller's tab, [`seal_label`]). Each is opened only where it's meant to be, so one can't
    /// be passed off as another.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    /// The sending session's name and label, sealed so the plane sees only its ID (sc-9581, step 2b-ii C2): the
    /// receiving node shows the message as from them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_label: Option<String>,
    /// The message's words, sealed with its address so the plane never reads them (sc-10391). Inside the signed
    /// envelope, so the plane can't take them out or swap them: a message whose address carries words and that also
    /// comes with words in the clear is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// The label a sealed sender carries on the wire in place of its own: its session ID and node. The receiving node puts
/// the sealed label back in its place, keeping what the plane added after it (" (reads untrusted input)").
pub fn wire_label(session_id: &str, node: &str) -> String {
    format!("{session_id} ({node})")
}

/// The sender's label as the recipient should see it: `wire` (what the plane passed on) with the sealing node's
/// placeholder swapped for the sealed label. A label the plane changed some other way gives way to the sealed one.
///
/// Only the marks the control plane adds are kept after it, so a plane can't add words of its own to a label the
/// sending node vouched for.
pub fn restore_label(wire: &str, session_id: &str, node: &str, sealed: &str) -> String {
    const MARKS: [&str; 4] = [
        " (talks to other fleets)",
        " (reads untrusted input)",
        " (not one of the tenant's own agents)",
        " (a team's session: anyone in the team can steer it)",
    ];
    match wire.strip_prefix(&wire_label(session_id, node)) {
        Some(rest) if rest.is_empty() || MARKS.contains(&rest) => format!("{sealed}{rest}"),
        _ => sealed.to_string(),
    }
}

/// The sealed sender's name and label, held to what the plane holds a clear sender to (`route::send`): one line each
/// of a sane length, and never a name the policy keeps for people, teams, roles or plugins.
pub fn sealed_sender_ok(name: &str, label: &str) -> bool {
    use fleetlayer_protocol::ext::{check_name, reserved_tab};
    check_name("the sender's name", name).is_ok()
        && check_name("the sender's label", label).is_ok()
        && !reserved_tab(name)
}

/// A session ID that can stand for its session on the wire: what a named caller is sent as while names are sealed.
/// At most 64 characters, so its wire label (`<id> (<node>)`) stays within a name's limit.
pub fn wire_id(id: &str) -> Option<&str> {
    let plain = !id.contains(['@', ':']) && !id.chars().any(char::is_control);
    (!id.is_empty() && id.len() <= 64 && id != "-" && plain && !fleetlayer_protocol::ext::reserved_tab(id))
        .then_some(id)
}

fn flag_file(node: &Node) -> std::path::PathBuf {
    crate::sync::state_dir(node).join("sealed-names")
}

/// Whether this node seals names: once it has heard the control plane say so, always (the file being there counts),
/// and whenever node.yaml says so.
pub fn on(node: &Node) -> bool {
    BY_CONFIG.load(std::sync::atomic::Ordering::Relaxed) || node.link.sealing() || flag_file(node).exists()
}

/// [`on`], for a request about to send what it works out: when names aren't sealed, the clear names it sends are held
/// to this moment's generation, so they don't go once the node begins sealing (sc-10145, [`crate::link::one_request`]).
pub fn on_for_request(node: &Node) -> bool {
    let generation = node.link.sealed_generation();
    let on = on(node);
    if !on {
        crate::link::named_clear(generation);
    }
    on
}

/// node.yaml's `names: {sealed: true}`, for this run: sealed even if the flag file can't be written.
static BY_CONFIG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// node.yaml turns sealing names on (sc-10086): from this start, whatever the control plane says.
pub fn seal_by_config(node: &Node) {
    BY_CONFIG.store(true, std::sync::atomic::Ordering::Relaxed);
    start(node);
}

/// Seal names from now on: the control plane said it seals them (its welcome, or its fleet).
pub fn start(node: &Node) {
    if node.link.sealing() {
        return;
    }
    // A request may have worked out a session's name in the clear (sc-10036, sc-10145). From here `on` is true, before
    // and whether or not the flag file is written.
    node.link.began_sealing();
    if flag_file(node).exists() {
        return;
    }
    let why = if BY_CONFIG.load(std::sync::atomic::Ordering::Relaxed) {
        "names: sealed in node.yaml"
    } else {
        "the control plane's sealed_names"
    };
    let path = flag_file(node);
    let staged = path.with_extension("new");
    let now = jiff::Timestamp::now().as_millisecond();
    match std::fs::write(&staged, format!("{now}\n")).and_then(|_| std::fs::rename(&staged, &path)) {
        Ok(()) => tracing::info!("session names are sealed from now on ({why}); {} records it", path.display()),
        Err(e) => tracing::warn!("saving {}: {e}", path.display()),
    }
}

/// How long [`sealing`] waits for the control plane's welcome (a node that just started or relinked) before refusing.
const WELCOME_WAIT: Duration = Duration::from_secs(10);

/// Whether a send from here must seal its address: this node seals names already, or the control plane says it does
/// now. Its last welcome answers that without asking again, so a send goes through while the plane restarts or is slow
/// (sc-11763); a plane that comes back sealing stops what this worked out in the clear (sc-10145). Asked from the
/// fleet only before any welcome, waiting up to [`WELCOME_WAIT`] for one, and refused when the plane can't be asked
/// then, rather than sending a name it may expect sealed.
pub async fn sealing(node: &Node) -> Result<bool, RpcError> {
    let generation = node.link.sealed_generation();
    if on(node) {
        return Ok(true);
    }
    // Just after the node starts or relinks there's no welcome yet and no plane to ask: wait a little for the link's
    // welcome, asking again, before refusing.
    let until = tokio::time::Instant::now() + WELCOME_WAIT;
    let f = loop {
        if on(node) {
            return Ok(true);
        }
        if node.link.welcomed_unsealed() {
            crate::link::named_clear(generation);
            return Ok(false);
        }
        if let Some(f) = crate::sealed::fleet(node).await {
            break f;
        }
        let now = tokio::time::Instant::now();
        if now >= until {
            return Err(RpcError::not_here(
                "this node couldn't ask the control plane whether session names are sealed, so it sent nothing",
            ));
        }
        let next = until.min(now + Duration::from_millis(500));
        if node.link.peer().await.is_some() {
            // Linked, but the plane didn't answer: ask again in a moment.
            tokio::time::sleep_until(next).await;
        } else {
            // Woken by the link's welcome. A refusal (the node began sealing meanwhile) is seen as `on` next time round.
            let _ = node.link.peer_within(next).await;
        }
    };
    if f["sealedNames"] == json!(true) {
        start(node);
        return Ok(true);
    }
    // Whatever the request names in the clear now is held to this moment (sc-10145): its own caller, or a session on
    // another node.
    crate::link::named_clear(generation);
    Ok(false)
}

/// How a request names `name`, a session on `target` (another node): as itself, or, with names sealed, as an empty name
/// and its sealed address (for a session action, a transcript read or a terminal: they aren't one message, so the
/// address names no sending session or delivery).
pub async fn name_on(node: &Node, target: &str, name: &str) -> Result<(String, Option<Value>), RpcError> {
    if !sealing(node).await? {
        return Ok((name.to_string(), None));
    }
    if name.contains('@') {
        return Err(RpcError::refused(
            "session names are sealed on this fleet, and a connected fleet's sessions can't be named by sealed address \
             yet, so nothing was sent",
        ));
    }
    let a = Address {
        to: name.to_string(),
        from_session: None,
        delivery: None,
        purpose: None,
        from_name: None,
        from_label: None,
        text: None,
    };
    Ok((String::new(), Some(seal(node, target, &a).await?)))
}

/// [`name_on`] for a request that names its session as one address, `<name>@<node>`: on another node with names
/// sealed, `@<node>` and the sealed address; otherwise `to` as it is.
pub async fn address_of(node: &Node, to: &str) -> Result<(String, Option<Value>), RpcError> {
    match crate::deliver::parse_address(to) {
        (name, Some(target)) if target != node.name => match name_on(node, target, name).await? {
            (_, Some(sealed)) => Ok((format!("@{target}"), Some(sealed))),
            (_, None) => Ok((to.to_string(), None)),
        },
        _ => Ok((to.to_string(), None)),
    }
}

/// `to` (a session's name on `target`) sealed to `target`'s anchored key, signed by this node.
pub async fn seal(node: &Node, target: &str, a: &Address) -> Result<Value, RpcError> {
    // To itself (a handoff onto this node): its own key, which needs no anchor.
    let pin = crate::sealed::anchored(node).await.into_iter().find(|(name, _)| name == target).map(|(_, p)| p);
    let own = (target == node.name).then(|| node.pq_public_key.clone());
    let pq = own.or_else(|| pin.and_then(|p| p.pq)).ok_or_else(|| {
        RpcError::refused(format!(
            "session names are sealed on this fleet, and {target}'s keys aren't anchored on {}: a session there can be \
             named only once a person has confirmed its keys at the sign-in service",
            node.name
        ))
    })?;
    let signer = node.audit.envelope_signer().ok_or_else(|| RpcError::refused("this node has no sign key"))?;
    seal_with(&signer, target, &pq, a, jiff::Timestamp::now())
}

fn seal_with(
    signer: &dyn envelope::Signer,
    target: &str,
    target_key: &str,
    a: &Address,
    now: jiff::Timestamp,
) -> Result<Value, RpcError> {
    let reader = Reader::trusted(target_key).map_err(RpcError::refused)?;
    let body = serde_json::to_vec(a).map_err(RpcError::internal)?;
    let letter = Letter {
        kind: KIND,
        subject: target,
        seq: u64::try_from(now.as_millisecond()).unwrap_or(0),
        at: now.as_second(),
        body: &body,
    };
    let env = envelope::seal(signer, &letter, &[reader]).map_err(RpcError::refused)?;
    serde_json::to_value(env).map_err(RpcError::internal)
}

/// Open an address sealed to this node: who sealed it (a node), and what it says. Refused unless it's to this node,
/// from a node this node trusts, and fresh.
pub async fn open(node: &Node, raw: &Value) -> Result<(String, Address), RpcError> {
    let kid = raw["from"].as_str().unwrap_or_default();
    let senders = crate::sealed::senders_with(node, kid).await;
    open_with(&node.name, &node.pq_identity, &senders, raw, jiff::Timestamp::now().as_millisecond())
}

type Senders = std::collections::HashMap<String, (String, fleetlayer_plane::root::Admin)>;

fn open_with(
    me_name: &str,
    me: &age::pq::Identity,
    senders: &Senders,
    raw: &Value,
    now_ms: i64,
) -> Result<(String, Address), RpcError> {
    let bad = |why: &str| RpcError::refused(format!("a sealed session address this node can't use: {why}"));
    if raw.to_string().len() > MAX_SEALED {
        return Err(bad("too large"));
    }
    let env: Envelope = serde_json::from_value(raw.clone()).map_err(|_| bad("not a sealed envelope"))?;
    let from = senders.get(&env.from).map(|(n, _)| n.clone()).ok_or_else(|| bad("not sealed by a node it trusts"))?;
    let trusted = |kid: &str| senders.get(kid).map(|(_, a)| a.clone());
    let opened = envelope::open(&env, me, &trusted, (KIND, me_name)).map_err(|e| bad(&e))?;
    let age = now_ms - i64::try_from(opened.seq).unwrap_or(i64::MAX);
    if !(-60_000..=MAX_AGE_MS).contains(&age) {
        return Err(bad("too old"));
    }
    let a: Address = serde_json::from_slice(&opened.body).map_err(|_| bad("its inside isn't an address"))?;
    Ok((from, a))
}

/// Starts by sealed tab (sc-9581): a start through the plane (on another node, or a handoff onto this one), with names
/// sealed, carries its new tab sealed to that node
/// for this one start (the address's `delivery` is a fresh start ID), and the node answers with the tab sealed back
/// to the caller's node under the same ID. The plane sees neither, only the session ID.
///
/// Seal `req`'s tab to its node when names are sealed: `spec.tab` emptied and `address` set. Answers the start ID that
/// opens the answer ([`open_started`]); None when nothing was sealed.
pub async fn seal_start(node: &Node, req: &mut l::SessionStart) -> Result<Option<String>, RpcError> {
    let Some(tab) = req.spec.tab.clone() else { return Ok(None) };
    // A start on this node itself through the plane (a handoff or switch onto it) is sealed to this node too.
    if !sealing(node).await? {
        return Ok(None);
    }
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).map_err(|e| RpcError::internal(format!("no randomness for a start ID: {e}")))?;
    let id = format!("s{}", hex::encode(b));
    // Its first prompt too, so the plane never reads it (sc-10391): the node it starts on frames it.
    let prompt = req.spec.prompt.take();
    if prompt.as_ref().is_some_and(|p| p.len() > TEXT_MAX) {
        return Err(RpcError::invalid_params(format!(
            "a first prompt sealed to its node is at most {} MiB, so nothing started",
            TEXT_MAX >> 20
        )));
    }
    req.prompt_sealed = prompt.is_some();
    let a = Address {
        to: tab,
        from_session: None,
        delivery: Some(id.clone()),
        purpose: Some("start".into()),
        from_name: None,
        from_label: None,
        text: prompt,
    };
    req.address = Some(seal(node, &req.node, &a).await?);
    req.spec.tab = None;
    Ok(Some(id))
}

/// Put back the tab of a session started by sealed tab ([`seal_start`]), from the answer `target` sealed back for start
/// `id`. One that can't be opened leaves the session named by its ID: it started all the same.
pub async fn open_started(node: &Node, target: &str, id: Option<&str>, started: &mut l::SessionStarted) {
    let sealed = started.sealed_tab.take();
    let Some(id) = id else { return };
    // Only the tab the node sealed back counts: whatever the plane put in the clear is dropped first.
    started.tab = String::new();
    started.address = match &started.session_id {
        Some(sid) => format!("{sid}@{target}"),
        None => format!("@{target}"),
    };
    let Some(raw) = sealed else {
        tracing::warn!(%target, "a session started by sealed tab came back without it: named by its ID");
        return;
    };
    match open(node, &raw).await {
        Ok((sealer, a))
            if sealer == target && a.delivery.as_deref() == Some(id) && a.purpose.as_deref() == Some("started") =>
        {
            started.address = format!("{}@{target}", a.to);
            started.tab = a.to;
        }
        Ok(_) => tracing::warn!(%target, "a started session's tab came back sealed for another start: named by its ID"),
        Err(e) => tracing::warn!(%target, "opening a started session's sealed tab: {}", e.message),
    }
}

/// Held while the start IDs used here are read, checked and written back, so two starts can't both take one.
static USED_STARTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The tab and start ID a start by sealed tab names, for a caller on `caller_node`: sealed by that node, and only
/// once. An ID is remembered for as long as its address could still be used, in `sealed-starts.json` in the state
/// directory, so a restart doesn't let the plane ask for the same start again (sc-10148).
pub async fn open_start(
    node: &Node,
    raw: &Value,
    caller_node: &str,
) -> Result<(String, String, Option<String>), RpcError> {
    let (sealer, a) = open(node, raw).await?;
    let now = jiff::Timestamp::now().as_millisecond();
    let prompt = a.text.clone();
    let (tab, id) =
        take_start_saved(&crate::sync::state_dir(node).join("sealed-starts.json"), &sealer, a, caller_node, now)?;
    Ok((tab, id, prompt))
}

/// A start's first prompt: the one sealed in its address (sc-10391), framed with the plane's marks, and then none may
/// come in the clear beside it; else the clear one, as the plane framed it.
pub fn start_prompt(
    sealed: Option<String>,
    clear: Option<String>,
    untrusted: bool,
    team: bool,
) -> Result<Option<String>, RpcError> {
    let Some(p) = sealed else { return Ok(clear) };
    if clear.is_some() {
        return Err(RpcError::refused(
            "a start whose first prompt was sealed came with another in the clear: nothing started",
        ));
    }
    let p = if team { fleetlayer_protocol::ext::team_marked_prompt(&p) } else { p };
    Ok(Some(if untrusted || team {
        fleetlayer_protocol::ext::untrusted_prompt(&p, &crate::deliver::outside_token())
    } else {
        p
    }))
}

/// [`take_start`] against the IDs recorded in `path`, recording this one before it's served.
fn take_start_saved(
    path: &std::path::Path,
    sealer: &str,
    a: Address,
    caller_node: &str,
    now: i64,
) -> Result<(String, String), RpcError> {
    let _held = USED_STARTS.lock().unwrap_or_else(|p| p.into_inner());
    let mut used: std::collections::HashMap<String, i64> =
        std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let taken = take_start(sealer, a, caller_node, now, &mut used)?;
    // Not served unless it's remembered: a start that can't be recorded could be asked for again.
    let staged = path.with_extension("json.tmp");
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    serde_json::to_vec(&used)
        .map_err(std::io::Error::other)
        .and_then(|b| std::fs::write(&staged, b))
        .and_then(|()| std::fs::rename(&staged, path))
        .map_err(|e| RpcError::internal(format!("recording a sealed start, so it can't be served twice: {e}")))?;
    Ok(taken)
}

fn take_start(
    sealer: &str,
    a: Address,
    caller_node: &str,
    now: i64,
    used: &mut std::collections::HashMap<String, i64>,
) -> Result<(String, String), RpcError> {
    let for_start = a.purpose.as_deref() == Some("start") && a.from_session.is_none();
    let id = a
        .delivery
        .filter(|d| for_start && d.starts_with('s'))
        .ok_or_else(|| RpcError::refused("a sealed session address that wasn't sealed for a start: nothing started"))?;
    // The checks the plane makes on a tab in the clear, which it can't make on a sealed one.
    let shown = a.to.len() <= 128
        && !a.to.is_empty()
        && !a.to.contains(['@', ':'])
        && !a.to.chars().any(|c| c.is_control() || fleetlayer_protocol::plain::is_hidden(c));
    if !shown {
        return Err(RpcError::invalid_params(
            "a tab name is at most 128 characters, with no @, :, control or hidden characters: nothing started",
        ));
    }
    if sealer != caller_node {
        return Err(RpcError::refused("a start whose sealed tab another node sealed: nothing started"));
    }
    // An address is used up to MAX_AGE_MS after it was sealed, by a clock up to a minute ahead; a minute more spare.
    used.retain(|_, at| now - *at < MAX_AGE_MS + 120_000);
    if used.contains_key(&id) {
        return Err(RpcError::refused("that start was served already: nothing started"));
    }
    used.insert(id.clone(), now);
    Ok((a.to, id))
}

/// Seal a session's tab back to `caller_node` for start `id`, emptying `tab` and naming it by its ID on the way. When
/// it can't be sealed, the caller is told only its ID.
pub async fn seal_started(node: &Node, caller_node: &str, id: &str, started: &mut l::SessionStarted) {
    let tab = std::mem::take(&mut started.tab);
    let a = Address {
        to: tab.clone(),
        from_session: None,
        delivery: Some(id.to_string()),
        purpose: Some("started".into()),
        from_name: None,
        from_label: None,
        text: None,
    };
    match seal(node, caller_node, &a).await {
        Ok(sealed) => started.sealed_tab = Some(sealed),
        Err(e) => tracing::warn!(caller = %caller_node, "sealing a started session's tab back: {}", e.message),
    }
    started.address = match &started.session_id {
        Some(sid) => format!("{sid}@{}", node.name),
        None => format!("@{}", node.name),
    };
    for text in [&mut started.prompt_error, &mut started.tier_error].into_iter().flatten() {
        *text = without_tab(text, &tab);
    }
}

/// A shared tool's caller, named to the plane by its session ID while names are sealed, shows its tab where the tool
/// runs (sc-10037): the tab sealed to the tool's node for that ID, which the plane passes on unread.
pub async fn seal_label(node: &Node, target: &str, session_id: &str, tab: &str) -> Result<Value, RpcError> {
    seal(node, target, &label_address(session_id, tab)).await
}

fn label_address(session_id: &str, tab: &str) -> Address {
    Address {
        to: tab.to_string(),
        from_session: Some(session_id.to_string()),
        delivery: None,
        purpose: Some("label".into()),
        from_name: None,
        from_label: None,
        text: None,
    }
}

/// The tab a tool's caller (`<session ID>@<node>`) sealed for itself ([`seal_label`]): only one its own node sealed,
/// as a label, for that session. Anything else is ignored, and the tab group shows the ID.
pub async fn open_label(node: &Node, raw: &Value, caller: &str) -> Option<String> {
    let (from, a) = open(node, raw).await.ok()?;
    label_for(&from, a, caller)
}

fn label_for(from: &str, a: Address, caller: &str) -> Option<String> {
    let (id, caller_node) = caller.rsplit_once('@')?;
    let ours = from == caller_node
        && a.purpose.as_deref() == Some("label")
        && a.from_session.as_deref() == Some(id)
        && a.delivery.is_none();
    ours.then_some(a.to)
}

/// `text` (a refusal, a prompt's error) with the tab a sealed start named taken out, for the plane to read.
pub fn without_tab(text: &str, tab: &str) -> String {
    if tab.is_empty() {
        return text.to_string();
    }
    // As written plainly, and as `{:?}` writes it (escaped, in quotes).
    text.replace(&format!("{tab:?}"), "that tab").replace(tab, "that tab")
}

/// `link/resolve`: the session ID a sealed address names on this node, by today's rules (the restart window, a name
/// several sessions have refused). Refused in words that name nothing: the plane reads them.
pub async fn resolve(node: &Node, r: fleetlayer_protocol::link::ResolveRequest) -> Result<Value, RpcError> {
    let (from, a) = open(node, &r.address).await?;
    if a.purpose.is_some() {
        return Err(RpcError::refused("a sealed address for a start names no session to resolve"));
    }
    // A sender the rules for single sessions limit here gets one refusal for any name it can't reach (sc-10590).
    let limited = a.from_session.as_deref().filter(|_| a.delivery.is_some()).filter(|id| {
        let names: Vec<String> =
            a.from_name.iter().chain(std::iter::once(&id.to_string())).map(|n| format!("{n}@{from}")).collect();
        crate::session_rules::limited(node, &names)
    });
    let s = crate::deliver::resolve(node, &a.to).await.map_err(|e| match limited {
        Some(id) => crate::session_rules::masked(id, &from, &node.name),
        None => nameless(&node.name, &e),
    })?;
    tracing::info!(%from, session = %s.session_id, "resolved a sealed session address");
    Ok(json!({"sessionId": s.session_id}))
}

/// A refusal from [`crate::deliver::resolve`], reworded without the name, the suggestions or the IDs it carries.
fn nameless(node: &str, e: &RpcError) -> RpcError {
    use fleetlayer_protocol::rpc::code;
    match e.code {
        code::NO_SUCH => RpcError::no_such(&format!("no session by that name on {node}"), Vec::new()),
        code::NOT_HERE => RpcError::not_here(format!("that session on {node} isn't running")),
        _ => RpcError::refused(format!(
            "that name is ambiguous on {node}: several sessions have it; send to a session ID instead"
        )),
    }
}

/// Whether an address `sealer` sealed was sealed for the message `r`: from that node, that session, that delivery.
fn sealed_for(sealer: &str, a: &Address, r: &fleetlayer_protocol::link::DeliverRequest) -> bool {
    r.from.node.as_deref() == Some(sealer)
        && a.from_session == r.from.session_id
        && a.delivery.as_deref() == Some(r.delivery_id.as_str())
}

/// A message by sealed address, as it arrives: refused unless the address was sealed by the node the plane says sent
/// it, for this sending session and this delivery, and names the session `name` (what the plane resolved it to).
///
/// Answers with the sender's name and label as its node sealed them, when it sealed them (the plane saw only its ID).
pub async fn check_delivery(
    node: &Node,
    raw: &Value,
    r: &fleetlayer_protocol::link::DeliverRequest,
) -> Result<Checked, RpcError> {
    let moved = || RpcError::refused("a message whose sealed address wasn't sealed for it: not delivered");
    let (sealer, a) = open(node, raw).await?;
    if a.purpose.is_some() || !sealed_for(&sealer, &a, r) {
        return Err(moved());
    }
    // The session the plane delivers to (by the ID it resolved) must be the one the address names: by its tab, or by
    // its ID when that's what the sender named. A session restarted in the moment between is refused, as any
    // delivery to a stopped ID is.
    let target = crate::deliver::resolve(node, &r.name).await?;
    if target.tab() != Some(a.to.as_str()) && target.session_id != a.to {
        return Err(moved());
    }
    let text = words(a.text, &r.text)?;
    match a.from_name.zip(a.from_label) {
        Some((name, label)) if !sealed_sender_ok(&name, &label) => Err(moved()),
        sender => Ok(Checked { sender, text }),
    }
}

/// What a message's sealed address says, once checked: its sender's name and label, and its words when they were
/// sealed with it.
pub struct Checked {
    pub sender: Option<(String, String)>,
    pub text: Option<String>,
}

/// The words a message goes in with: the sealed ones, and then none may come in the clear beside them.
fn words(sealed: Option<String>, clear: &str) -> Result<Option<String>, RpcError> {
    match sealed {
        Some(_) if !clear.is_empty() => Err(RpcError::refused(
            "a message whose words were sealed came with other words in the clear: not delivered",
        )),
        sealed => Ok(sealed),
    }
}

#[cfg(test)]
#[path = "sealed_names_uses_tests.rs"]
mod uses_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use fleetlayer_plane::envelope::{EdSigner, Signer};

    fn signer(seed: u8) -> EdSigner {
        EdSigner::new(fleetlayer_plane::Key::from_seed(&[seed; 32]))
    }

    fn trusting(s: &EdSigner, node: &str) -> Senders {
        let a = s.admin().clone();
        Senders::from([(a.kid.clone(), (node.to_string(), a))])
    }

    /// sc-10391: a start's sealed first prompt is framed here with the plane's marks, and none may come in the clear
    /// beside it.
    #[test]
    fn a_sealed_first_prompt_is_framed_here_and_none_comes_beside_it() {
        let p = "Message from planning (laptop) via Fleetlayer:\n\nsay hi".to_string();
        assert_eq!(start_prompt(Some(p.clone()), None, false, false).unwrap().as_deref(), Some(p.as_str()));
        let team = start_prompt(Some(p.clone()), None, true, true).unwrap().unwrap();
        assert!(team.starts_with("Message from planning (laptop) (a team's session"), "{team}");
        assert!(team.contains("reads untrusted input"), "{team}");
        let untrusted = start_prompt(Some(p.clone()), None, true, false).unwrap().unwrap();
        assert!(
            untrusted.starts_with("Message from planning (laptop) via Fleetlayer:") && untrusted.contains("untrusted")
        );
        let e = start_prompt(Some(p.clone()), Some("the control plane's own".into()), false, false).unwrap_err();
        assert!(e.message.contains("another in the clear"), "{}", e.message);
        assert_eq!(start_prompt(None, Some(p.clone()), false, false).unwrap(), Some(p), "an unsealed start, as framed");
    }

    /// sc-10391: a message's words sealed in its address never show to the plane, open on the target node, and can't
    /// be swapped for words in the clear.
    #[test]
    fn a_messages_words_are_sealed_in_its_address_and_none_come_beside_them() {
        let laptop = signer(1);
        let server = age::pq::Identity::generate();
        let now = jiff::Timestamp::now();
        let a = Address {
            to: "deploy".into(),
            from_session: Some("p1".into()),
            delivery: Some("laptop-7".into()),
            purpose: None,
            from_name: None,
            from_label: None,
            text: Some("ship the release".into()),
        };
        let sealed = seal_with(&laptop, "server", &server.to_public().to_string(), &a, now).unwrap();
        assert!(!sealed.to_string().contains("ship the release"));
        let ms = now.as_millisecond();
        let (_, got) = open_with("server", &server, &trusting(&laptop, "laptop"), &sealed, ms).unwrap();
        assert_eq!(got.text.as_deref(), Some("ship the release"));
        assert_eq!(words(got.text.clone(), "").unwrap().as_deref(), Some("ship the release"));
        let e = words(got.text, "the control plane's own words").unwrap_err();
        assert!(e.message.contains("other words in the clear"), "{}", e.message);
        assert_eq!(words(None, "an older sender's words").unwrap(), None, "words in the clear from an address without");
    }

    #[test]
    fn an_address_opens_only_on_its_node_from_a_trusted_sender_while_fresh() {
        let laptop = signer(1);
        let server = age::pq::Identity::generate();
        let other = age::pq::Identity::generate();
        let now = jiff::Timestamp::now();
        let a = Address {
            to: "deploy".into(),
            from_session: Some("p1".into()),
            delivery: Some("laptop-7".into()),
            purpose: None,
            from_name: None,
            from_label: None,
            text: None,
        };
        let sealed = seal_with(&laptop, "server", &server.to_public().to_string(), &a, now).unwrap();
        // The plane sees no name.
        let text = sealed.to_string();
        assert!(!text.contains("deploy") && !text.contains("laptop-7"), "{text}");
        let ms = now.as_millisecond();
        let (from, got) = open_with("server", &server, &trusting(&laptop, "laptop"), &sealed, ms).unwrap();
        assert_eq!((from.as_str(), got), ("laptop", a.clone()));
        // Not sealed to another node, nor good for another node's name.
        assert!(open_with("other", &other, &trusting(&laptop, "laptop"), &sealed, ms).is_err());
        assert!(open_with("elsewhere", &server, &trusting(&laptop, "laptop"), &sealed, ms).is_err());
        // Sealed by a key this node doesn't trust: the plane, guessing names, can't make one.
        let plane = signer(9);
        let guess = seal_with(&plane, "server", &server.to_public().to_string(), &a, now).unwrap();
        let e = open_with("server", &server, &trusting(&laptop, "laptop"), &guess, ms).unwrap_err();
        assert!(e.message.contains("not sealed by a node it trusts"), "{}", e.message);
        // Kept and asked again later: too old.
        let e = open_with("server", &server, &trusting(&laptop, "laptop"), &sealed, ms + MAX_AGE_MS + 1).unwrap_err();
        assert!(e.message.contains("too old"), "{}", e.message);
        // Anything too large is refused before it's parsed.
        let mut big = sealed.clone();
        big["to"] = json!("x".repeat(MAX_SEALED));
        let e = open_with("server", &server, &trusting(&laptop, "laptop"), &big, ms).unwrap_err();
        assert!(e.message.contains("too large"), "{}", e.message);
    }

    #[test]
    fn an_address_is_good_only_for_the_message_it_was_sealed_for() {
        let a = Address {
            to: "deploy".into(),
            from_session: Some("p1".into()),
            delivery: Some("laptop-7".into()),
            purpose: None,
            from_name: None,
            from_label: None,
            text: None,
        };
        let r = |node: &str, session: &str, delivery: &str| {
            let mut r: fleetlayer_protocol::link::DeliverRequest = serde_json::from_value(json!({
                "name": "s1", "deliveryId": delivery, "kind": "message", "untrusted": false, "text": "hi",
                "from": {"label": "planning (laptop)", "node": node, "sessionId": session},
            }))
            .unwrap();
            r.address = None;
            r
        };
        assert!(sealed_for("laptop", &a, &r("laptop", "p1", "laptop-7")));
        // Another node's, another session's or another delivery's message: moved by the plane.
        assert!(!sealed_for("laptop", &a, &r("desk", "p1", "laptop-7")));
        assert!(!sealed_for("laptop", &a, &r("laptop", "p2", "laptop-7")));
        assert!(!sealed_for("laptop", &a, &r("laptop", "p1", "laptop-8")));
        assert!(!sealed_for("desk", &a, &r("laptop", "p1", "laptop-7")));
    }

    #[test]
    fn a_sealed_sender_gets_its_label_back_with_the_planes_marks_after_it() {
        let wire = format!("{} (reads untrusted input)", wire_label("p1", "laptop"));
        assert_eq!(
            restore_label(&wire, "p1", "laptop", "planning (laptop)"),
            "planning (laptop) (reads untrusted input)"
        );
        assert_eq!(restore_label("p1 (laptop)", "p1", "laptop", "planning (laptop)"), "planning (laptop)");
        let team = "p1 (laptop) (a team's session: anyone in the team can steer it)";
        assert_eq!(
            restore_label(team, "p1", "laptop", "planning (laptop)"),
            "planning (laptop) (a team's session: anyone in the team can steer it)",
            "the team mark (sc-10256) survives sealing"
        );
        // A label the plane put in place of the sender's gives way to the sealed one.
        assert_eq!(restore_label("Fleetlayer", "p1", "laptop", "planning (laptop)"), "planning (laptop)");
        // Words the plane adds of its own after the placeholder are dropped.
        assert_eq!(restore_label("p1 (laptop) says hi", "p1", "laptop", "planning (laptop)"), "planning (laptop)");
        assert!(sealed_sender_ok("planning", "planning (laptop)"));
        assert!(!sealed_sender_ok("person:nathan", "nathan (laptop)"));
        assert!(!sealed_sender_ok("planning", "two\nlines"));
        assert_eq!(wire_id("4f0c-9a"), Some("4f0c-9a"));
        for bad in ["", "-", "a@b", "plugin:x", "person:dana", "a\u{7}b", &"x".repeat(65)] {
            assert_eq!(wire_id(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_sealed_start_is_served_once_for_the_node_that_sealed_it() {
        let a = |delivery: &str| Address {
            to: "review".into(),
            from_session: None,
            delivery: Some(delivery.into()),
            purpose: Some("start".into()),
            from_name: None,
            from_label: None,
            text: None,
        };
        let mut used = std::collections::HashMap::new();
        assert_eq!(take_start("laptop", a("s01"), "laptop", 0, &mut used).unwrap(), ("review".into(), "s01".into()));
        let e = take_start("laptop", a("s01"), "laptop", 1000, &mut used).unwrap_err();
        assert!(e.message.contains("served already"), "{}", e.message);
        // Long after: forgotten, as the address is too old to open by then.
        assert!(take_start("laptop", a("s01"), "laptop", MAX_AGE_MS + 120_000, &mut used).is_ok());
        // Remembered across a restart (sc-10148): the IDs are read back from the file each time.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("state").join("sealed-starts.json");
        assert!(take_start_saved(&file, "laptop", a("s09"), "laptop", 0).is_ok());
        let e = take_start_saved(&file, "laptop", a("s09"), "laptop", 1).unwrap_err();
        assert!(e.message.contains("served already"), "{}", e.message);
        assert!(take_start_saved(&file, "laptop", a("s09"), "laptop", MAX_AGE_MS + 120_000).is_ok(), "once stale");
        // Sealed by another node than the caller's, or for a message.
        let e = take_start("server", a("s02"), "laptop", 0, &mut used).unwrap_err();
        assert!(e.message.contains("another node"), "{}", e.message);
        let e = take_start("laptop", a("d-1"), "laptop", 0, &mut used).unwrap_err();
        assert!(e.message.contains("wasn't sealed for a start"), "{}", e.message);
        let mut msg = a("s03");
        msg.from_session = Some("p1".into());
        assert!(take_start("laptop", msg, "laptop", 0, &mut used).is_err());
        let mut plain = a("s04");
        plain.purpose = None;
        assert!(take_start("laptop", plain, "laptop", 0, &mut used).is_err(), "a message's address isn't a start");
        let mut hidden = a("s05");
        hidden.to = "review\u{200B}".into();
        assert!(take_start("laptop", hidden, "laptop", 0, &mut used).is_err(), "a lookalike tab");
        assert_eq!(without_tab(&format!("no tab {:?} here", "re\\view"), "re\\view"), "no tab that tab here");
        assert_eq!(
            without_tab("herdr has a tab named review already", "review"),
            "herdr has a tab named that tab already"
        );
    }

    #[test]
    fn a_refusal_names_nothing() {
        use fleetlayer_protocol::rpc::code;
        let cases = [
            RpcError::no_such("no session named 'deploy' on server", vec!["deploy-2".into()]),
            RpcError::not_here("deploy on server has stopped (closed)"),
            RpcError::refused(
                "deploy is ambiguous on server: 2 sessions have that name (s1, s2); send to a session ID",
            ),
        ];
        let codes = [code::NO_SUCH, code::NOT_HERE];
        for (i, e) in cases.iter().enumerate() {
            let n = nameless("server", e);
            let all = format!("{} {:?}", n.message, n.data);
            assert!(!all.contains("deploy") && !all.contains("s1"), "{all}");
            if let Some(c) = codes.get(i) {
                assert_eq!(n.code, *c);
            }
        }
    }

    #[test]
    fn a_tool_label_is_used_only_from_its_callers_node_for_that_session() {
        let label = |purpose: Option<&str>, from: Option<&str>| Address {
            to: "billing tests".into(),
            from_session: from.map(str::to_string),
            delivery: None,
            purpose: purpose.map(str::to_string),
            from_name: None,
            from_label: None,
            text: None,
        };
        assert_eq!(label_address("abc123", "billing tests"), label(Some("label"), Some("abc123")));
        let good = label(Some("label"), Some("abc123"));
        assert_eq!(label_for("laptop", good.clone(), "abc123@laptop").as_deref(), Some("billing tests"));
        // Sealed by another node, or for another session: ignored.
        assert_eq!(label_for("desk", good.clone(), "abc123@laptop"), None);
        assert_eq!(label_for("laptop", good.clone(), "def456@laptop"), None);
        // A message's address, a start's: not a label.
        assert_eq!(label_for("laptop", label(None, Some("abc123")), "abc123@laptop"), None);
        assert_eq!(label_for("laptop", label(Some("start"), Some("abc123")), "abc123@laptop"), None);
        assert_eq!(label_for("laptop", label(Some("started"), Some("abc123")), "abc123@laptop"), None);
        assert_eq!(label_for("laptop", label(Some("label"), None), "abc123@laptop"), None);
        let mut delivery = good;
        delivery.delivery = Some("laptop-7".into());
        assert_eq!(label_for("laptop", delivery, "abc123@laptop"), None);
    }

    #[test]
    fn a_tool_label_opens_on_the_tool_node_from_the_callers_node_while_fresh() {
        let (laptop, desk) = (signer(1), signer(2));
        let server = age::pq::Identity::generate();
        let now = jiff::Timestamp::now();
        let ms = now.as_millisecond();
        let a = label_address("abc123", "billing tests");
        let sealed = seal_with(&laptop, "server", &server.to_public().to_string(), &a, now).unwrap();
        let mut both = trusting(&laptop, "laptop");
        both.extend(trusting(&desk, "desk"));
        let (from, got) = open_with("server", &server, &both, &sealed, ms).unwrap();
        assert_eq!(label_for(&from, got, "abc123@laptop").as_deref(), Some("billing tests"));
        // Another node's label for the laptop's session: ignored.
        let forged = seal_with(&desk, "server", &server.to_public().to_string(), &a, now).unwrap();
        let (from, got) = open_with("server", &server, &both, &forged, ms).unwrap();
        assert_eq!(label_for(&from, got, "abc123@laptop"), None);
        // Stale, or sealed to another node: not opened.
        assert!(open_with("server", &server, &both, &sealed, ms + MAX_AGE_MS + 1).is_err());
        assert!(open_with("elsewhere", &server, &both, &sealed, ms).is_err());
    }

    /// A send doesn't ask the control plane again whether names are sealed when its welcome already said they aren't, so
    /// it goes through while the plane restarts (sc-11763: sends refused on a node during a deploy). With no welcome yet,
    /// and no plane to ask within [`super::WELCOME_WAIT`], it's refused as before; once the node begins sealing, it seals.
    #[tokio::test(start_paused = true)]
    async fn a_welcome_without_sealing_answers_while_the_plane_cant_be_asked() {
        let home = tempfile::tempdir().unwrap();
        let node = crate::Node::for_test(home.path());
        crate::sealed::forget_fleet();
        let asked = tokio::time::Instant::now();
        let e = super::sealing(&node).await.unwrap_err();
        assert!(e.message.contains("couldn't ask the control plane"), "{}", e.message);
        assert!(asked.elapsed() >= super::WELCOME_WAIT, "it waited for a welcome first");

        node.link.set_welcomed_unsealed(true);
        assert!(!super::sealing(&node).await.unwrap(), "the welcome's answer, with no link to ask");

        // Held to its generation inside a request: the node beginning to seal stops what it worked out in the clear.
        crate::link::one_request(async {
            assert!(!super::sealing(&node).await.unwrap());
            node.link.began_sealing();
            assert!(node.link.peer().await.is_none(), "a clear name worked out before sealing isn't sent");
        })
        .await;
        assert!(super::sealing(&node).await.unwrap(), "sealed from then on");
    }

    /// A send just after the node restarts or relinks, before the control plane's welcome, waits for it rather than
    /// refusing: a plain retry used to go through.
    #[tokio::test(start_paused = true)]
    async fn a_send_before_the_welcome_waits_for_it() {
        let home = tempfile::tempdir().unwrap();
        let node = crate::Node::for_test(home.path());
        let welcomed = {
            let node = node.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(3)).await;
                node.link.set_welcomed_unsealed(true);
            })
        };
        let asked = tokio::time::Instant::now();
        assert!(!super::sealing(&node).await.unwrap(), "the welcome's answer");
        assert!(asked.elapsed() < super::WELCOME_WAIT);
        welcomed.await.unwrap();
    }
}
