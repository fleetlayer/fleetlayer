//! Switching a session to another harness (`fleetlayer session switch`, `docs/usage.md`): the old session writes its
//! handoff note, and once it's idle this node closes it and starts the new harness in the same tab and folder with
//! the handoff, which the control plane links to the old one, giving the new session its usage tier and parent. If
//! the new one doesn't start, the old one is resumed by its ID with a line saying why, so the work is never left with
//! no session. A turn is never cut: the switch waits for the old session to be idle.
//!
//! A switch is kept in `switches.json` from just before it closes the old session until it's done, so a node that
//! restarts finishes it; and an answer that doesn't say whether the new session started is settled by looking in the
//! tab once this node's start of it has ended, never by resuming the old one blindly
//! (`crates/fleetlayer-models/src/handoff_switch.rs`, sc-9944).

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use fleetlayer_protocol::ext::Status;
use fleetlayer_protocol::link::{SessionAction, StartSpec};
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};

use crate::Node;
use crate::sessions::Session;

/// How long the switch waits for the old session to go idle (finish its turn, or the person to answer its prompt).
const IDLE_WITHIN: Duration = Duration::from_secs(30 * 60);
/// How long it waits for the closed session's tab to go.
const CLOSED_WITHIN: Duration = Duration::from_secs(60);
/// How long, once no start of the tab runs on this node, it looks for the new session there.
const LISTED_WITHIN: Duration = Duration::from_secs(60);
/// How long after the handoff was sent the control plane can still ask this node to start its session: its own wait
/// for the start (160 s) and a margin.
const START_WAIT: Duration = Duration::from_secs(180);
/// How many times an unsure switch looks in the tab and tries to resume the old session before leaving it to the
/// next restart.
const SETTLE_TRIES: usize = 3;
/// After a restart, how long it waits for the tab's session manager to list its sessions before finishing a switch.
const LISTING_WAIT: Duration = Duration::from_secs(10 * 60);
/// The longest one look in the tab waits for starts of it to end.
const LOOK_CAP: Duration = Duration::from_secs(10 * 60);
/// How often a switch that couldn't settle tries again (and is reported as the node's problem meanwhile).
const RETRY_EVERY: Duration = Duration::from_secs(5 * 60);

/// A switch that has closed, or is about to close, its old session: what resuming it takes.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    pub old: String,
    pub tab: String,
    pub cwd: String,
    /// The old session's harness.
    pub from: String,
    /// The harness it switches to.
    pub to: String,
    pub manager: Option<String>,
    pub why: Option<String>,
}

/// The switches under way on this node, kept in `switches.json` in its state directory.
#[derive(Default)]
pub struct Switches {
    path: Option<PathBuf>,
    pending: std::sync::Mutex<BTreeMap<String, Pending>>,
    /// Sessions a switch is running for now, in this process: a second switch of one is refused, and a restart's
    /// leftovers leave it alone.
    running: std::sync::Mutex<std::collections::BTreeSet<String>>,
    /// Tabs whose switch couldn't settle yet (no session found there, and the old one not resumed), by old session.
    stuck: std::sync::Mutex<BTreeMap<String, String>>,
}

/// One running switch's hold on its session, let go when the switch ends.
struct Running(Arc<Node>, String);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.switches.running.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.1);
    }
}

impl Switches {
    pub fn new(dir: PathBuf) -> Switches {
        let path = dir.join("switches.json");
        let pending = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Switches {
            path: Some(path),
            pending: std::sync::Mutex::new(pending),
            running: Default::default(),
            stuck: Default::default(),
        }
    }

    fn hold(node: &Arc<Node>, old: &str) -> Option<Running> {
        let mut running = node.switches.running.lock().unwrap_or_else(|e| e.into_inner());
        running.insert(old.to_string()).then(|| Running(node.clone(), old.to_string()))
    }

    fn save(&self, pending: &BTreeMap<String, Pending>) {
        let Some(path) = &self.path else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("json.tmp");
        let saved = serde_json::to_vec(pending).ok().is_some_and(|b| std::fs::write(&tmp, b).is_ok());
        if !saved || std::fs::rename(&tmp, path).is_err() {
            tracing::warn!("couldn't save {}", path.display());
        }
    }

    fn add(&self, p: Pending) {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending.insert(p.old.clone(), p);
        self.save(&pending);
    }

    fn done(&self, old: &str) {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if pending.remove(old).is_some() {
            self.save(&pending);
        }
    }

    /// The node's problems: each tab a switch left with no session it could find, while it tries again.
    pub fn problems(&self) -> Vec<String> {
        let stuck = self.stuck.lock().unwrap_or_else(|e| e.into_inner());
        stuck
            .values()
            .map(|tab| {
                format!(
                    "the switch of tab {tab} left it with no session it could find; it tries again every few minutes"
                )
            })
            .collect()
    }

    fn all(&self) -> Vec<Pending> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect()
    }
}

/// What `node/session_switch` asks for.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ask {
    /// The session to switch: a tab or session ID on this node, or the caller when absent.
    pub to: Option<String>,
    pub harness: String,
    pub note: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub why: Option<String>,
}

/// Start a switch: answered at once (the old session is often the caller, still in its turn), carried out in the
/// background once it's idle. Refused here for a session on another node, a harness it already runs, or no note.
pub async fn start(node: &Arc<Node>, ask: Ask, caller: Option<&Session>) -> Result<Value, RpcError> {
    let old = match ask.to.as_deref() {
        None => caller
            .cloned()
            .ok_or_else(|| RpcError::invalid_params("say which session to switch: a shell isn't a session"))?,
        Some(t) => match crate::deliver::parse_address(t) {
            (_, Some(n)) if n != node.name => {
                return Err(RpcError::refused(format!(
                    "{t} is on another node: run fleetlayer session switch on {n}, where it runs"
                )));
            }
            (name, _) => crate::deliver::resolve(node, name).await?,
        },
    };
    let from_harness = old.meta.harness.clone().unwrap_or_default();
    if from_harness.split('-').next() == Some(ask.harness.as_str()) {
        return Err(RpcError::invalid_params(format!("it already runs {}", ask.harness)));
    }
    if ask.note.as_deref().is_none_or(|n| n.trim().is_empty()) {
        return Err(RpcError::invalid_params(
            "write a handoff note first (--note or --note-file): where things stand, what's next, what to watch out for",
        ));
    }
    let tab = old.tab().map(str::to_string).ok_or_else(|| {
        RpcError::invalid_params("a session with no tab name can't be switched in place: hand it off instead")
    })?;
    let cwd =
        old.cwd.clone().ok_or_else(|| RpcError::invalid_params("its folder isn't known, so it can't be switched"))?;
    let caller_name = Session::caller_on(node, caller).await?;
    let answer = json!({"switching": format!("{tab}@{}", node.name), "to": ask.harness,
        "when": "once it's idle: if it's you, end your turn now"});
    let hold = Switches::hold(node, &old.session_id)
        .ok_or_else(|| RpcError::refused(format!("{tab}@{} is being switched already", node.name)))?;
    // It sends the caller's name later: under the rule its request worked it out under (sc-10145).
    tokio::spawn(crate::link::carry(run(node.clone(), old, tab, cwd, from_harness, ask, caller_name, hold)));
    Ok(answer)
}

fn idle(s: &Session) -> bool {
    matches!(s.status(), Status::Idle | Status::Done) && s.meta.blocked_prompt().is_none()
}

#[allow(clippy::too_many_arguments, reason = "one switch's parts, passed once from start to its task")]
async fn run(
    node: Arc<Node>,
    old: Session,
    tab: String,
    cwd: String,
    from: String,
    ask: Ask,
    caller: String,
    _hold: Running,
) {
    let id = old.session_id.clone();
    let who = format!("{tab}@{}", node.name);
    // Idle first: a turn is never cut mid-change.
    let deadline = tokio::time::Instant::now() + IDLE_WITHIN;
    loop {
        match node.registry.get(&id).await {
            Some(s) if idle(&s) => break,
            Some(_) if tokio::time::Instant::now() < deadline => tokio::time::sleep(Duration::from_secs(2)).await,
            Some(_) => {
                tell(&node, &id, &format!(
                    "The switch to {} didn't happen: this session wasn't idle within {} minutes. Run fleetlayer session \
                     switch again once you've stopped.",
                    ask.harness,
                    IDLE_WITHIN.as_secs() / 60
                ))
                .await;
                return;
            }
            None => {
                tracing::info!(session = %who, "a session to switch ended before it went idle");
                return;
            }
        }
    }
    // Kept before the close, so a restart from here on finishes the switch.
    let pending = Pending {
        old: id.clone(),
        tab: tab.clone(),
        cwd: cwd.clone(),
        from,
        to: ask.harness.clone(),
        manager: old.manager.clone(),
        why: ask.why.clone(),
    };
    node.switches.add(pending.clone());
    if let Err(e) = crate::act::act(
        &node,
        &id,
        SessionAction::Close { discard_draft: false, force: true },
        ask.why.clone(),
        caller.clone(),
        None,
    )
    .await
    {
        // An answer that didn't come may have closed it all the same: then the switch goes on.
        let closed = !crate::deliver::not_delivered(&e) && closed_within(&node, &id).await;
        if !closed {
            node.switches.done(&id);
            tell(
                &node,
                &id,
                &format!(
                    "The switch to {} didn't happen: this session couldn't be closed ({}).",
                    ask.harness, e.message
                ),
            )
            .await;
            return;
        }
    }
    if !closed_within(&node, &id).await {
        node.switches.done(&id);
        tell(
            &node,
            &id,
            &format!("The switch to {} didn't happen: this session didn't close within a minute.", ask.harness),
        )
        .await;
        return;
    }
    // In the session manager it ran in: the new agent takes over its tab, not a tab in another manager.
    let handoff = crate::handoffs::Ask {
        to: node.name.clone(),
        note: ask.note.clone(),
        harness: Some(ask.harness.clone()),
        model: ask.model.clone(),
        effort: ask.effort.clone(),
        why: ask.why.clone(),
        manager: old.manager.clone(),
        ..Default::default()
    };
    // What runs in the tab before the handoff: none of it is the new session, so none of it is closed (hosted audit).
    let before = in_tab(&node, &pending).await;
    let sent = tokio::time::Instant::now();
    let settled = match crate::handoffs::send(
        &node,
        who.clone(),
        Some(&old),
        tab.clone(),
        cwd.clone(),
        handoff,
        None,
        true,
    )
    .await
    {
        Ok(h) => {
            tracing::info!(session = %who, handoff = %h.handoff, to = %ask.harness, "switched");
            // Started isn't working: a harness that turns its model down still starts, and fails at the first turn.
            let new = match h.started.session_id.clone() {
                Some(id) => Some(id),
                None => id_in_tab(&node, &pending, &before).await,
            };
            match new {
                Some(new) => match refused_at_first_turn(&node, &new).await {
                    Some(code) => {
                        let why = refused_text(&ask.harness, ask.model.as_deref(), &code);
                        tracing::warn!(session = %who, to = %ask.harness, %code, "the switch's new session can't run");
                        close_new(&node, &new, &caller, ask.why.clone()).await;
                        settle_in_time(&node, &pending, &why, None).await
                    }
                    None => {
                        // It runs, but maybe not on the model asked for (Codex runs its default, sc-13300).
                        if let Some(e) = &h.started.model_error {
                            tell(&node, &new, &other_model_text(e)).await;
                        }
                        true
                    }
                },
                None => true,
            }
        }
        // nothing started: carry on where it was
        Err(e) if e.certainly_not_started() => {
            tracing::warn!(session = %who, to = %ask.harness, "the switch's new session didn't start: {}", e.message);
            settle_in_time(
                &node,
                &pending,
                &failed_text(&ask.harness, &format!("it didn't start ({})", e.message)),
                None,
            )
            .await
        }
        // it may have started, or may yet: look in the tab once no start of it can still come
        Err(e) => {
            tracing::warn!(session = %who, to = %ask.harness, "the switch's answer didn't say: {}", e.message);
            settle_in_time(
                &node,
                &pending,
                &failed_text(&ask.harness, &format!("it didn't start ({})", e.message)),
                Some(sent),
            )
            .await
        }
    };
    if settled {
        node.switches.done(&id);
    }
}

/// The request errors that mean a new session can't work at all: its harness turns its model down.
const REFUSED: &[&str] = &["model_not_found"];
/// How long the switch watches the new session's first turn for one of them.
const FIRST_TURN_WITHIN: Duration = Duration::from_secs(120);

/// The error code, from [`REFUSED`], that the new session's first turn ended with; none once it has answered, ended,
/// gone idle after working with no such error, or kept going past [`FIRST_TURN_WITHIN`]. Says in the log which.
async fn refused_at_first_turn(node: &Node, id: &str) -> Option<String> {
    let deadline = tokio::time::Instant::now() + FIRST_TURN_WITHIN;
    let range = first_turn_range();
    let mut seen = Seen::default();
    loop {
        let s = node.registry.get(id).await;
        let state = s.as_ref().map(|s| (s.running(), idle(s)));
        let mut end = None;
        if let Ok(chunk) = crate::transcripts::read_here(node, id, &range).await {
            use base64::Engine as _;
            let data = base64::engine::general_purpose::STANDARD.decode(chunk.data).unwrap_or_default();
            end = first_turn_end(&String::from_utf8_lossy(&data));
        }
        let late = tokio::time::Instant::now() >= deadline;
        match seen.step(state, end, late) {
            Watch::Wait => tokio::time::sleep(Duration::from_secs(2)).await,
            Watch::Refused(code) => return Some(code),
            Watch::Stop(why) => {
                tracing::info!(session = %id, "the switch stopped watching its new session's first turn: {why}");
                return None;
            }
        }
    }
}

/// What the first-turn watch has seen of the new session so far.
#[derive(Default)]
struct Seen {
    listed: bool,
    working: bool,
}

/// What the first-turn watch does next.
#[derive(Debug, PartialEq)]
enum Watch {
    Wait,
    Refused(String),
    Stop(&'static str),
}

impl Seen {
    /// One look: the session's state (`(running, idle)`, none while it isn't listed), how its first turn ended (if
    /// it has), and whether the watch is out of time. A fresh session isn't listed for a moment after it starts, and
    /// may read as idle before its first prompt runs: neither ends the watch (sc-13289's live check, 17 Dec 2026),
    /// only its going away once listed, or idle after working.
    fn step(&mut self, state: Option<(bool, bool)>, end: Option<Result<(), String>>, late: bool) -> Watch {
        match end {
            Some(Err(code)) => return Watch::Refused(code),
            Some(Ok(())) => return Watch::Stop("it answered"),
            None => {}
        }
        match state {
            Some((true, idle)) => {
                self.listed = true;
                if !idle {
                    self.working = true;
                } else if self.working {
                    return Watch::Stop("its first turn ended with no refusal");
                }
            }
            Some((false, _)) | None if self.listed => return Watch::Stop("it ended"),
            _ => {}
        }
        if late { Watch::Stop("it hadn't finished its first turn within two minutes") } else { Watch::Wait }
    }
}

/// What the watch reads of the new session's transcript: from its start, where the first turn is however long the
/// session has run since (a tail could end in a later refusal, hosted audit), as timeline items.
fn first_turn_range() -> fleetlayer_protocol::link::TranscriptRange {
    fleetlayer_protocol::link::TranscriptRange {
        offset: Some(0),
        max: Some(256 * 1024),
        timeline: Some(true),
        kinds: Some(vec!["assistant".into(), "notice".into()]),
        ..Default::default()
    }
}

/// How a timeline's first turn ended, when it has: `Ok` at the agent's first words, `Err` with the code of a
/// [`REFUSED`] request before them.
fn first_turn_end(timeline: &str) -> Option<Result<(), String>> {
    for i in timeline.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
        if i["kind"] == "assistant" {
            return Some(Ok(()));
        }
        if let Some(code) = i["code"].as_str().filter(|c| REFUSED.contains(c)) {
            return Some(Err(code.to_string()));
        }
    }
    None
}

/// What the old session is told when the new one refused its model at the first turn, as its first prompt.
fn refused_text(harness: &str, model: Option<&str>, code: &str) -> String {
    let name = display_name(harness);
    let what = model.map_or_else(|| name.to_string(), |m| format!("the model {m}"));
    let which = if model.is_some() { "that model" } else { "its default model" };
    format!(
        "The switch to {what} failed: {name} refused {which} on its first turn ({code}). That attempt was closed, and \
         you're back in this session. Carry on with your work."
    )
}

/// What the new session is told when it runs a different model from the one its switch named: the start's
/// `model_error`, which names both, spoken to the session.
fn other_model_text(model_error: &str) -> String {
    let said = model_error.replacen(", so the session runs its default,", ", so you're running its default,", 1);
    format!("The switch worked. {said}. Carry on with your work.")
}

/// What the old session is told when the switch's new session didn't start, or may not have: `how`, then [`BACK`].
fn failed_text(harness: &str, how: &str) -> String {
    format!("The switch to {} failed: {how}. {BACK}", display_name(harness))
}

/// The end of a reason a switch that failed resumes its old session with.
const BACK: &str = "You're back in this session. Carry on with your work.";

/// A harness as people name it.
fn display_name(harness: &str) -> &str {
    match harness {
        "claude" => "Claude Code",
        "codex" => "Codex",
        h => h,
    }
}

/// The ID of the session running in the switch's tab other than the old one.
async fn id_in_tab(node: &Node, p: &Pending, before: &BTreeSet<String>) -> Option<String> {
    let deadline = tokio::time::Instant::now() + LISTED_WITHIN;
    loop {
        if let Some(id) = in_tab(node, p).await.into_iter().find(|id| !before.contains(id)) {
            return Some(id);
        }
        if tokio::time::Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// The sessions other than the old one running in the switch's tab, in its session manager.
async fn in_tab(node: &Node, p: &Pending) -> BTreeSet<String> {
    node.registry
        .all()
        .await
        .into_iter()
        .filter(|s| {
            s.session_id != p.old
                && s.running()
                && s.tab() == Some(p.tab.as_str())
                && (p.manager.is_none() || s.manager == p.manager)
        })
        .map(|s| s.session_id)
        .collect()
}

/// Close the new session a switch started, which can't work, and wait for its tab to go.
async fn close_new(node: &Arc<Node>, id: &str, caller: &str, why: Option<String>) {
    let close = SessionAction::Close { discard_draft: true, force: true };
    if let Err(e) = crate::act::act(node, id, close, why, caller.to_string(), None).await {
        tracing::warn!(session = %id, "closing a switch's new session that can't run: {}", e.message);
    }
    if !closed_within(node, id).await {
        tracing::warn!(session = %id, "a switch's new session that can't run didn't close within a minute");
    }
}

/// `settle`, tried again every `RETRY_EVERY` while it can't settle, with the tab reported as the node's problem
/// meanwhile. Answers once it's settled.
async fn settle_in_time(node: &Arc<Node>, p: &Pending, why: &str, mut sent: Option<tokio::time::Instant>) -> bool {
    loop {
        if settle(node, p, why, sent).await {
            node.switches.stuck.lock().unwrap_or_else(|e| e.into_inner()).remove(&p.old);
            return true;
        }
        node.switches.stuck.lock().unwrap_or_else(|e| e.into_inner()).insert(p.old.clone(), p.tab.clone());
        tokio::time::sleep(RETRY_EVERY).await;
        sent = None;
    }
}

/// Whether the old session runs again (resumed, or never closed after all).
async fn old_running(node: &Node, p: &Pending) -> bool {
    node.registry.get(&p.old).await.is_some_and(|s| s.running())
}

/// Whether the session `id` stops running within `CLOSED_WITHIN`.
async fn closed_within(node: &Node, id: &str) -> bool {
    let deadline = tokio::time::Instant::now() + CLOSED_WITHIN;
    loop {
        if !node.registry.get(id).await.is_some_and(|s| s.running()) {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// A session other than the old one running in the switch's tab, in its session manager.
async fn new_in_tab(node: &Node, p: &Pending) -> bool {
    node.registry.all().await.iter().any(|s| {
        s.session_id != p.old
            && s.running()
            && s.tab() == Some(p.tab.as_str())
            && (p.manager.is_none() || s.manager == p.manager)
    })
}

/// Whether a new session shows in the tab before `quiet` and, after it, `LISTED_WITHIN` with no start of the tab
/// running on this node: a start holds its tab from its checks until its session is listed, so the look waits it out.
async fn look(node: &Node, p: &Pending, quiet: tokio::time::Instant) -> bool {
    let mut until = quiet.max(tokio::time::Instant::now());
    let cap = until + LOOK_CAP;
    loop {
        if new_in_tab(node, p).await {
            return true;
        }
        let now = tokio::time::Instant::now();
        if crate::start::starting_tab(&p.tab) && now < cap {
            until = until.max(now + LISTED_WITHIN);
        } else if now >= until {
            return false;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// A switch whose new session didn't start, or may not have: switched if one runs in the tab, otherwise the old one
/// resumed. With `sent`, the answer didn't say, and the look first waits out any start the control plane may still
/// ask for. Answers whether it's settled; one that isn't stays in `switches.json` for the next restart.
async fn settle(node: &Arc<Node>, p: &Pending, why: &str, sent: Option<tokio::time::Instant>) -> bool {
    let mut quiet = match sent {
        Some(at) => (at + START_WAIT).max(tokio::time::Instant::now() + LISTED_WITHIN),
        None => tokio::time::Instant::now(),
    };
    for _ in 0..SETTLE_TRIES {
        if look(node, p, quiet).await {
            tracing::info!(tab = %p.tab, to = %p.to, "switched (the new session showed in its tab)");
            return true;
        }
        if old_running(node, p).await {
            return true;
        }
        match resume(node, p, why).await {
            Ok(()) => return true,
            // the resume may have gone through all the same (it waits at its startup screen, or showed late)
            Err(_) if old_running(node, p).await => return true,
            // refused, often because something now runs in the tab or is starting there: look again
            Err(e) => tracing::warn!(tab = %p.tab, "resuming the session a switch closed: {}", e.message),
        }
        quiet = tokio::time::Instant::now() + LISTED_WITHIN;
    }
    tracing::error!(tab = %p.tab, "a switch left its tab with no session it could find; it tries again");
    false
}

/// The old session, resumed by its ID in its own tab, told why.
async fn resume(node: &Arc<Node>, p: &Pending, why: &str) -> Result<(), RpcError> {
    let spec = StartSpec {
        tab: Some(p.tab.clone()),
        cwd: Some(p.cwd.clone()),
        harness: Some(p.from.clone()),
        prompt: Some(why.to_string()),
        resume: Some(p.old.clone()),
        model: crate::kept_model::of(node, &p.old).await,
        effort: None,
        notify: None,
        profile: None,
        manager: p.manager.clone(),
        preset: None,
        surface: None,
        speaker: None,
    };
    let started = crate::start::open(node, spec, None, p.why.clone(), None, None).await?;
    // Resumed, but not listed in time to take the line (a Codex thread resumed through its daemon, sc-13307): told
    // once it joins its pane.
    if started.prompt_delivered == Some(false) {
        tracing::info!(tab = %p.tab, "the resumed session didn't take the switch's line in time; it's told once it's listed");
        tokio::spawn(tell_once_running(node.clone(), p.old.clone(), why.to_string()));
    }
    Ok(())
}

/// How long a resumed session has to show up before the line its resume couldn't give it is dropped.
const TELL_WITHIN: Duration = Duration::from_secs(5 * 60);

/// Tell session `id` `text` once it runs (listed under its ID), within [`TELL_WITHIN`].
async fn tell_once_running(node: Arc<Node>, id: String, text: String) {
    let deadline = tokio::time::Instant::now() + TELL_WITHIN;
    loop {
        if node.registry.get(&id).await.is_some_and(|s| s.running()) {
            tell(&node, &id, &text).await;
            return;
        }
        if tokio::time::Instant::now() >= deadline {
            tracing::warn!(session = %id, "a resumed session never showed up to be told why its switch failed: {text}");
            return;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

/// Finish the switches a restart cut short, each once its tab's session manager has listed its sessions: switched if a
/// new session runs in the tab, untouched if the old one still runs (it was never closed), and otherwise settled as
/// for an answer that didn't say. A switch running in this process is left to it.
pub async fn finish_pending(node: Arc<Node>) {
    let since = tokio::time::Instant::now();
    for p in node.switches.all() {
        tokio::spawn(finish_one(node.clone(), p, since));
    }
}

async fn finish_one(node: Arc<Node>, p: Pending, since: tokio::time::Instant) {
    let Some(_hold) = Switches::hold(&node, &p.old) else { return };
    let until = since + LISTING_WAIT;
    while !node.registry.has_listed(p.manager.as_deref()) {
        if tokio::time::Instant::now() >= until {
            tracing::warn!(tab = %p.tab, "a switch a restart cut short waits for its session manager to list its sessions");
            return;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let settled = if new_in_tab(&node, &p).await {
        tracing::info!(tab = %p.tab, to = %p.to, "a switch a restart cut short had switched");
        true
    } else if old_running(&node, &p).await && !closed_within(&node, &p.old).await {
        // still running a minute on: the restart came before the close (one under way would have ended by now)
        tracing::info!(tab = %p.tab, "a switch a restart cut short hadn't closed its session");
        true
    } else {
        let why = failed_text(&p.to, "the node restarted partway through");
        // the control plane may still be starting the new session, over the link this node has made since
        settle_in_time(&node, &p, &why, Some(since)).await
    };
    if settled {
        node.switches.done(&p.old);
    }
}

/// A line to the session about its switch, from this node.
async fn tell(node: &Node, session_id: &str, text: &str) {
    let from = fleetlayer_protocol::ext::From { label: "Fleetlayer".into(), ..Default::default() };
    let marks = crate::deliver::Marks { queue: true, ..Default::default() };
    if let Err(e) = crate::deliver::send(node, session_id, text, from, None, marks).await {
        tracing::info!(session = %session_id, "couldn't tell a session about its switch: {}", e.message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::Role;
    use fleetlayer_protocol::acp::SessionInfo;
    use fleetlayer_protocol::ext;

    async fn node_with_worker() -> Arc<Node> {
        let d = tempfile::tempdir().unwrap();
        let node = Node::for_test(d.path());
        let meta =
            ext::SessionMeta { harness: Some("claude".into()), tab: Some("worker".into()), ..Default::default() };
        let info = SessionInfo {
            session_id: "s1".into(),
            cwd: Some("/home/me/app".into()),
            title: None,
            updated_at: None,
            meta: Some(ext::meta_with(ext::meta_key::SESSION, &meta)),
        };
        node.registry.replace("herdr", Role::Manager, vec![info]).await;
        node
    }

    fn pending(old: &str) -> Pending {
        Pending {
            old: old.into(),
            tab: "worker".into(),
            cwd: "/home/me/app".into(),
            from: "claude".into(),
            to: "codex".into(),
            manager: Some("herdr".into()),
            why: None,
        }
    }

    /// A first turn that ends in a refused model is a switch that didn't work; a reply, or an error a retry gets past
    /// (overloaded), isn't (sc-13289).
    #[test]
    fn a_first_turn_ended_by_a_refused_model_is_found() {
        let refused = r#"{"id":"1.0","kind":"notice","text":"There's an issue with the selected model (x).","code":"model_not_found"}"#;
        assert_eq!(first_turn_end(refused), Some(Err("model_not_found".to_string())));
        let answered = r#"{"id":"1.0","kind":"assistant","text":"switched"}"#;
        assert_eq!(first_turn_end(answered), Some(Ok(())));
        // the agent's words first: a later refusal isn't the first turn's
        assert_eq!(first_turn_end(&format!("{answered}\n{refused}")), Some(Ok(())));
        let overloaded = r#"{"id":"1.0","kind":"notice","text":"API Error: overloaded","code":"overloaded_error"}"#;
        assert_eq!(first_turn_end(overloaded), None);
        assert_eq!(first_turn_end(""), None);
    }

    /// The old session is told which switch failed, why, and that it's back (sc-13289).
    #[test]
    fn the_old_session_is_told_the_model_was_refused() {
        assert_eq!(
            refused_text("claude", Some("no-such-model"), "model_not_found"),
            "The switch to the model no-such-model failed: Claude Code refused that model on its first turn \
             (model_not_found). That attempt was closed, and you're back in this session. Carry on with your work."
        );
        assert!(
            refused_text("claude", None, "model_not_found").starts_with(
                "The switch to Claude Code failed: Claude Code refused its default model on its first turn"
            )
        );
    }

    /// Only a session that wasn't running in the tab before the handoff is the switch's new one: another agent's
    /// session in that tab (another pane) is never watched or closed, whatever its transcript ends with (hosted audit).
    #[tokio::test(start_paused = true)]
    async fn a_session_already_in_the_tab_is_never_taken_for_the_new_one() {
        crate::test_watchdog::watch();
        let d = tempfile::tempdir().unwrap();
        let node = Node::for_test(d.path());
        let info = |id: &str| SessionInfo {
            session_id: id.into(),
            cwd: Some("/home/me/app".into()),
            title: None,
            updated_at: None,
            meta: Some(ext::meta_with(
                ext::meta_key::SESSION,
                &ext::SessionMeta { harness: Some("claude".into()), tab: Some("worker".into()), ..Default::default() },
            )),
        };
        node.registry.replace("herdr", Role::Manager, vec![info("s1"), info("other")]).await;
        let p = pending("s1");
        let before = in_tab(&node, &p).await;
        assert_eq!(before, BTreeSet::from(["other".to_string()]));
        assert_eq!(id_in_tab(&node, &p, &before).await, None, "the session that was already there");
        node.registry.replace("herdr", Role::Manager, vec![info("s1"), info("other"), info("new")]).await;
        assert_eq!(id_in_tab(&node, &p, &before).await.as_deref(), Some("new"));
    }

    /// The watch reads the first turn from the top of the transcript, never a tail a later refusal could end.
    /// The live switch on 17 Dec 2026: the new session wasn't listed yet when the watch began, then read as idle
    /// before its prompt ran, and refused its model 0.6 seconds in. The watch must wait through both and catch it.
    #[test]
    fn the_watch_waits_for_a_fresh_session_to_be_listed_and_to_run() {
        let mut seen = Seen::default();
        assert_eq!(seen.step(None, None, false), Watch::Wait, "not listed yet");
        assert_eq!(seen.step(Some((true, true)), None, false), Watch::Wait, "listed, idle before its prompt");
        assert_eq!(seen.step(Some((true, false)), None, false), Watch::Wait, "working");
        let refused = Some(Err("model_not_found".to_string()));
        assert_eq!(seen.step(Some((true, true)), refused, false), Watch::Refused("model_not_found".into()));
        // A refusal that lands between two looks, while it still reads as idle from before its prompt.
        let mut seen = Seen::default();
        seen.step(Some((true, true)), None, false);
        let refused = Some(Err("model_not_found".to_string()));
        assert_eq!(seen.step(Some((true, true)), refused, false), Watch::Refused("model_not_found".into()));
    }

    /// The watch stops on an answer, on a session that went away once listed, on idle after working, and at its
    /// deadline: never while a fresh session has yet to show.
    #[test]
    fn the_watch_stops_only_on_what_ends_a_first_turn() {
        let mut seen = Seen::default();
        assert_eq!(seen.step(Some((true, false)), Some(Ok(())), false), Watch::Stop("it answered"));
        let mut seen = Seen::default();
        assert_eq!(seen.step(Some((true, false)), None, false), Watch::Wait);
        assert_eq!(seen.step(None, None, false), Watch::Stop("it ended"));
        let mut seen = Seen::default();
        assert_eq!(seen.step(Some((true, true)), None, false), Watch::Wait);
        assert_eq!(seen.step(Some((false, true)), None, false), Watch::Stop("it ended"));
        let mut seen = Seen::default();
        seen.step(Some((true, false)), None, false);
        assert_eq!(seen.step(Some((true, true)), None, false), Watch::Stop("its first turn ended with no refusal"));
        let mut seen = Seen::default();
        assert_eq!(seen.step(None, None, false), Watch::Wait);
        assert!(matches!(seen.step(None, None, true), Watch::Stop(w) if w.contains("two minutes")));
    }

    #[test]
    fn the_first_turn_is_read_from_the_start() {
        let r = first_turn_range();
        assert_eq!((r.offset, r.tail, r.timeline), (Some(0), None, Some(true)));
    }

    /// The line a resume couldn't give waits until the resumed session runs, then goes in (sc-13307).
    #[tokio::test(start_paused = true)]
    async fn a_resumed_session_is_told_once_it_runs() {
        crate::test_watchdog::watch();
        let d = tempfile::tempdir().unwrap();
        let node = Node::for_test(d.path());
        let told = tokio::spawn(tell_once_running(node.clone(), "s1".into(), "why".into()));
        tokio::time::sleep(Duration::from_secs(10)).await;
        assert!(!told.is_finished(), "waits while it isn't listed");
        let meta = ext::SessionMeta { harness: Some("codex".into()), tab: Some("worker".into()), ..Default::default() };
        let info = SessionInfo {
            session_id: "s1".into(),
            cwd: Some("/w".into()),
            title: None,
            updated_at: None,
            meta: Some(ext::meta_with(ext::meta_key::SESSION, &meta)),
        };
        node.registry.replace("herdr", Role::Manager, vec![info]).await;
        tokio::time::timeout(Duration::from_secs(10), told).await.expect("told once it runs").unwrap();
        // Never listed: it gives up at the deadline.
        let gone = tokio::spawn(tell_once_running(node.clone(), "s2".into(), "why".into()));
        tokio::time::sleep(TELL_WITHIN + Duration::from_secs(5)).await;
        assert!(gone.is_finished());
    }

    /// A switch to Codex with a model it doesn't know tells the new session which model it runs (sc-13300).
    #[test]
    fn a_switch_on_a_different_model_says_so() {
        let e = "Codex doesn't know the model no-such-model-qa, so the session runs its default, gpt-6.3-astra";
        assert_eq!(
            other_model_text(e),
            "The switch worked. Codex doesn't know the model no-such-model-qa, so you're running its default, \
             gpt-6.3-astra. Carry on with your work."
        );
        assert_eq!(other_model_text("Pi runs x"), "The switch worked. Pi runs x. Carry on with your work.");
        // The start's own words, as start_model writes them: speaking to the session must still find its phrase.
        let said = crate::start_model::other_model("codex", "no-such-model-qa", "gpt-6.3-astra").unwrap();
        assert!(other_model_text(&said).contains("so you're running its default, gpt-6.3-astra"), "{said}");
    }

    /// The old session is told why the switch failed, in the same words whichever way it did.
    #[test]
    fn a_failed_switch_says_why_in_one_shape() {
        assert_eq!(
            failed_text("claude", "it didn't start (no such tab)"),
            "The switch to Claude Code failed: it didn't start (no such tab). You're back in this session. Carry on \
             with your work."
        );
        assert!(failed_text("codex", "the node restarted partway through").starts_with("The switch to Codex failed:"));
    }

    /// A session idle from the start (its prompt hasn't run) or never listed doesn't end the watch at once: on a
    /// real switch both happen in the first second, before the refusal (sc-13289's live check). The watch waits to
    /// its deadline, then ends without a refusal, even when the transcript can't be read.
    #[tokio::test(start_paused = true)]
    async fn the_first_turns_watch_waits_out_an_idle_or_unlisted_session() {
        crate::test_watchdog::watch();
        let d = tempfile::tempdir().unwrap();
        let node = Node::for_test(d.path());
        let meta = ext::SessionMeta {
            harness: Some("claude".into()),
            tab: Some("worker".into()),
            status: Some(Status::Idle),
            ..Default::default()
        };
        let info = SessionInfo {
            session_id: "s1".into(),
            cwd: Some("/home/me/app".into()),
            title: None,
            updated_at: None,
            meta: Some(ext::meta_with(ext::meta_key::SESSION, &meta)),
        };
        node.registry.replace("herdr", Role::Manager, vec![info]).await;
        for id in ["s1", "not-listed"] {
            let began = tokio::time::Instant::now();
            assert_eq!(refused_at_first_turn(&node, id).await, None, "{id}");
            assert!(began.elapsed() >= FIRST_TURN_WITHIN, "{id} waited to the deadline");
        }
    }

    /// A switch is kept on disk until it's done, so a node that restarts finds it (sc-9944).
    #[test]
    fn a_switch_under_way_survives_a_restart() {
        let d = tempfile::tempdir().unwrap();
        let switches = Switches::new(d.path().into());
        switches.add(pending("s1"));
        switches.add(pending("s2"));
        switches.done("s2");
        assert_eq!(Switches::new(d.path().into()).all(), vec![pending("s1")]);
        switches.done("s1");
        assert!(Switches::new(d.path().into()).all().is_empty());
    }

    /// A switch that a restart cut short is done once a new session runs in its tab: the old one isn't resumed
    /// beside it.
    #[tokio::test]
    async fn a_new_session_in_the_tab_finishes_a_switch_cut_short() {
        crate::test_watchdog::watch();
        let node = node_with_worker().await;
        let meta = ext::SessionMeta { harness: Some("codex".into()), tab: Some("worker".into()), ..Default::default() };
        let new = SessionInfo {
            session_id: "s2".into(),
            cwd: Some("/home/me/app".into()),
            title: None,
            updated_at: None,
            meta: Some(ext::meta_with(ext::meta_key::SESSION, &meta)),
        };
        node.registry.replace("herdr", Role::Manager, vec![new]).await;
        node.switches.add(pending("s1"));
        assert!(new_in_tab(&node, &pending("s1")).await);
        finish_one(node.clone(), pending("s1"), tokio::time::Instant::now()).await;
        assert!(node.switches.all().is_empty());
        assert!(node.registry.get("s1").await.is_none(), "the old session wasn't resumed");
    }

    /// The old session, still running in its tab, isn't a switched one.
    #[tokio::test]
    async fn the_old_session_alone_in_its_tab_is_not_switched() {
        crate::test_watchdog::watch();
        let node = node_with_worker().await;
        assert!(!new_in_tab(&node, &pending("s1")).await);
        // nor is a session of that tab name in another session manager
        let mut other = pending("s0");
        other.manager = Some("tmux".into());
        assert!(!new_in_tab(&node, &other).await);
    }

    /// The old session running again (resumed, or never closed after all) settles a switch: nothing is resumed beside
    /// it, and a stuck one stops being the node's problem.
    #[tokio::test]
    async fn the_old_session_running_settles_a_switch() {
        crate::test_watchdog::watch();
        let node = node_with_worker().await;
        node.switches.stuck.lock().unwrap().insert("s1".into(), "worker".into());
        assert_eq!(node.switches.problems().len(), 1);
        assert!(node.switches.problems()[0].contains("tab worker"), "{:?}", node.switches.problems());
        assert!(settle_in_time(&node, &pending("s1"), "codex didn't start", None).await);
        assert!(node.switches.problems().is_empty());
    }

    /// A switch still running holds its session: a second one is refused, and a restart's leftover leaves it alone.
    #[tokio::test]
    async fn a_running_switch_holds_its_session() {
        crate::test_watchdog::watch();
        let node = node_with_worker().await;
        let hold = Switches::hold(&node, "s1").expect("first");
        assert!(Switches::hold(&node, "s1").is_none());
        node.switches.add(pending("s1"));
        finish_one(node.clone(), pending("s1"), tokio::time::Instant::now()).await;
        assert_eq!(node.switches.all(), vec![pending("s1")], "left to the running switch");
        drop(hold);
        assert!(Switches::hold(&node, "s1").is_some());
    }

    /// A switch whose old session never closed (the restart came first) is done, and the session left alone.
    #[tokio::test(start_paused = true)]
    async fn a_switch_cut_short_before_its_close_leaves_the_session_alone() {
        crate::test_watchdog::watch();
        let node = node_with_worker().await;
        node.switches.add(pending("s1"));
        finish_one(node.clone(), pending("s1"), tokio::time::Instant::now()).await;
        assert!(node.switches.all().is_empty());
        assert!(node.registry.get("s1").await.is_some_and(|s| s.running()));
    }

    fn ask(to: &str, harness: &str, note: Option<&str>) -> Ask {
        Ask { to: Some(to.into()), harness: harness.into(), note: note.map(str::to_string), ..Default::default() }
    }

    #[tokio::test]
    async fn a_switch_needs_a_note_another_harness_and_the_sessions_own_node() {
        crate::test_watchdog::watch();
        let node = node_with_worker().await;
        let e = start(&node, ask("worker", "codex", None), None).await.unwrap_err();
        assert!(e.message.contains("write a handoff note first"), "{}", e.message);
        let e = start(&node, ask("worker", "claude", Some("n")), None).await.unwrap_err();
        assert!(e.message.contains("already runs claude"), "{}", e.message);
        let e = start(&node, ask("worker@server", "codex", Some("n")), None).await.unwrap_err();
        assert!(e.message.contains("run fleetlayer session switch on server"), "{}", e.message);
        let e = start(&node, Ask { harness: "codex".into(), note: Some("n".into()), ..Default::default() }, None)
            .await
            .unwrap_err();
        assert!(e.message.contains("a shell isn't a session"), "{}", e.message);
    }
}
