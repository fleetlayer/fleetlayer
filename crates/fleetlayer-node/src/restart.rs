//! Restarting a session (`fleetlayer session restart`, sc-10353): its agent closed and resumed by its session ID in
//! the same tab and folder, so it picks up what changed since it started (an upgrade of its harness, a new MCP server,
//! a plugin; `docs/usage.md` says which changes need one). Everything kept by its session ID stays: its usage tier,
//! project, shares, subscriptions and watches, and the session that started it, which hears nothing of the restart.
//! The arguments from node.yaml's `harnesses:` apply as at every resume.
//!
//! It waits for a safe moment: never while someone is typing in it (a draft) or a prompt, menu or dialog shows, and a
//! working session only once its turn ends, unless `now`. After the resume, a session that was working, or had
//! background work running (shells, Monitors, agents: none survives its process), is told in one line that it was
//! restarted, why, and which of that work stopped, and to carry on; one that was idle with nothing running is told
//! nothing, and opens idle.
//!
//! While it's restarting, the control plane isn't told it ended: its parent, its watchers and the `session.status`
//! channel see it as unknown for those seconds, not gone ([`shown`]), for [`HIDDEN_FOR`] at most. If the resume
//! fails, or the restart ends any other way, the session is shown as it is. Plugins on this node see the real close.
//!
//! A reason from anyone but this machine's own shell reaches the session as that caller's message, one short line,
//! never as the person's own words.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use fleetlayer_protocol::ext::{BackgroundTask, InputState, Status};
use fleetlayer_protocol::link::{SessionAction, StartSpec};
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};
use tokio::time::Instant;

use crate::Node;
use crate::sessions::Session;

/// How long a restart waits for a safe moment (its turn to end, a draft to be sent, a prompt to be answered).
const SAFE_WITHIN: Duration = Duration::from_secs(30 * 60);
/// How long it waits for the closed session's tab to go.
const CLOSED_WITHIN: Duration = Duration::from_secs(60);
/// The longest the control plane is kept from hearing that a restarting session ended: its close, its resume (which
/// waits up to 110 s for the agent's ready screen) and a margin.
const HIDDEN_FOR: Duration = Duration::from_secs(5 * 60);

/// Sessions a restart holds, by session ID: from its close on, until when their end is kept from the control plane.
static RESTARTING: LazyLock<Mutex<HashMap<String, Option<Instant>>>> = LazyLock::new(Default::default);

/// Sessions whose restart is resuming them now: that resume, and no other, keeps their parent and skips the room check.
static RESUMING: LazyLock<Mutex<std::collections::HashSet<String>>> = LazyLock::new(Default::default);

/// Whether the resume of `session_id` under way is its restart's own.
pub fn resuming(session_id: &str) -> bool {
    RESUMING.lock().unwrap_or_else(|e| e.into_inner()).contains(session_id)
}

/// Marks a restart's resume while it runs.
struct Resuming(String);

impl Resuming {
    fn new(id: &str) -> Resuming {
        RESUMING.lock().unwrap_or_else(|e| e.into_inner()).insert(id.to_string());
        Resuming(id.to_string())
    }
}

/// A restart's resume of `id` under way, for tests elsewhere: marked until the guard drops.
#[cfg(test)]
pub fn resuming_for_test(id: &str) -> impl Drop {
    Resuming::new(id)
}

impl Drop for Resuming {
    fn drop(&mut self) {
        RESUMING.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.0);
    }
}

fn restarting() -> std::sync::MutexGuard<'static, HashMap<String, Option<Instant>>> {
    RESTARTING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether `session_id` is being restarted now: its resume keeps the session that started it, and its end isn't
/// reported.
pub fn is_restarting(session_id: &str) -> bool {
    restarting().get(session_id).copied().flatten().is_some_and(|until| Instant::now() < until)
}

/// One restart's hold on its session: a second restart of it is refused, and its end is reported again once the hold
/// goes.
struct Hold(String, Option<std::sync::Weak<Node>>);

impl Hold {
    fn take(session_id: &str, node: Option<&Arc<Node>>) -> Option<Hold> {
        let mut r = restarting();
        if r.contains_key(session_id) {
            return None;
        }
        r.insert(session_id.to_string(), None);
        Some(Hold(session_id.to_string(), node.map(Arc::downgrade)))
    }

    /// From the close on, the end is hidden for [`HIDDEN_FOR`] at most; when that runs out the session is shown as it
    /// is, even if the restart is still going.
    fn closing(&self) {
        restarting().insert(self.0.clone(), Some(Instant::now() + HIDDEN_FOR));
        if let Some(node) = self.1.clone() {
            let id = self.0.clone();
            tokio::spawn(async move {
                tokio::time::sleep(HIDDEN_FOR + Duration::from_secs(1)).await;
                if let Some(node) = node.upgrade() {
                    node.registry.resend(&id).await;
                }
            });
        }
    }
}

/// Let the session go, and show the control plane how it really is now: however the restart ended, a panic too.
impl Drop for Hold {
    fn drop(&mut self) {
        restarting().remove(&self.0);
        if let Some(node) = self.1.as_ref().and_then(std::sync::Weak::upgrade)
            && let Ok(rt) = tokio::runtime::Handle::try_current()
        {
            let id = self.0.clone();
            rt.spawn(async move { node.registry.resend(&id).await });
        }
    }
}

/// A session as the control plane is shown it: while it's being restarted and has stopped running, it's still
/// running, its status unknown and `restarting` set, so nobody is told it's gone. `None`: its end isn't sent at all.
pub fn shown(mut session: Value) -> Value {
    let Some(id) = session["sessionId"].as_str() else { return session };
    if !is_restarting(id) {
        return session;
    }
    let stopped = !session["ended"].is_null() || session["meta"]["running"] == json!(false);
    if stopped {
        session["ended"] = Value::Null;
        session["meta"]["running"] = json!(true);
        session["meta"]["status"] = json!("unknown");
    }
    session["meta"]["restarting"] = json!(true);
    session
}

/// What `node/session_restart` asks for.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ask {
    /// A tab or session ID on this node; the caller when absent.
    pub to: Option<String>,
    /// Why, for its line after the resume and the logs (`--reason`).
    pub reason: Option<String>,
    /// Restart it even while it's working, cutting its turn.
    #[serde(default)]
    pub now: bool,
    /// Answer once it's done (resumed, or failed), not at once.
    #[serde(default)]
    pub wait: bool,
    /// Answer with how it went if it's done within this long, else that it's under way (a restart for a caller
    /// elsewhere, whose answer the control plane waits 35 s for).
    #[serde(skip)]
    pub wait_up_to: Option<Duration>,
    /// How long to wait for a working session to finish its turn, in seconds (30 minutes by default).
    pub idle_within: Option<u64>,
    pub why: Option<String>,
}

/// What a restart came to, for `--wait` and a rolling restart.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    pub session: String,
    /// `restarted`, `skipped` (no safe moment came: a draft, a prompt, a turn that didn't end) or `failed`.
    pub result: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Whether it was told it was restarted (it was working or had background work).
    pub told: bool,
}

/// Restart a session on this node: carried out in the background (the session is often the caller, in its turn), or
/// with `wait`, answered with its outcome.
pub async fn start(node: &Arc<Node>, ask: Ask, caller: Option<&Session>) -> Result<Value, RpcError> {
    let by = Session::caller_on(node, caller).await?;
    let s = match ask.to.as_deref() {
        None => caller
            .cloned()
            .ok_or_else(|| RpcError::invalid_params("say which session to restart: a shell isn't one"))?,
        Some(t) => match crate::deliver::parse_address(t) {
            // Through the control plane, checked there as `close`, and answered as soon as its node takes it on.
            (_, Some(n)) if n != node.name => {
                if ask.wait {
                    return Err(RpcError::invalid_params(
                        "--wait is for a session on this node: fleetlayer sessions shows when one on another is back",
                    ));
                }
                let action =
                    SessionAction::Restart { reason: ask.reason.clone(), now: ask.now, idle_within: ask.idle_within };
                let caller_id = caller.filter(|_| by != "-").map(|c| c.session_id.clone());
                let done = crate::act::act(node, t, action, ask.why.clone(), by, caller_id).await?;
                let who = format!("{}@{n}", done.tab.clone().unwrap_or(done.session_id.clone()));
                // `restarted`, `skipped` or `failed` when it was done in time; `restarting` when it's still under way.
                return Ok(json!({"session": who, "sessionId": done.session_id, "result": done.done,
                    "detail": done.note}));
            }
            (name, _) => crate::deliver::resolve(node, name).await?,
        },
    };
    begin(node, ask, Some(s), by).await
}

/// Restart a session on this node for `by`: `s`, or the one `ask.to` names.
pub async fn begin(node: &Arc<Node>, ask: Ask, s: Option<Session>, by: String) -> Result<Value, RpcError> {
    let s = match (s, ask.to.as_deref()) {
        (Some(s), _) => s,
        (None, Some(t)) => crate::deliver::resolve(node, t).await?,
        (None, None) => return Err(RpcError::invalid_params("say which session to restart")),
    };
    let harness = s.meta.harness.clone().unwrap_or_else(|| "claude".into());
    if !matches!(harness.split('-').next(), Some("claude" | "codex")) {
        return Err(RpcError::invalid_params(format!("restarting a {harness} session isn't supported yet")));
    }
    let tab = s.tab().map(str::to_string).ok_or_else(|| {
        RpcError::invalid_params("a session with no tab name can't be restarted in place: close and resume it")
    })?;
    let cwd =
        s.cwd.clone().ok_or_else(|| RpcError::invalid_params("its folder isn't known, so it can't be resumed"))?;
    let who = format!("{tab}@{}", node.name);
    let hold = Hold::take(&s.session_id, Some(node))
        .ok_or_else(|| RpcError::refused(format!("{who} is being restarted already")))?;
    let job = Job { node: node.clone(), s, tab, cwd, harness, ask, by, hold };
    let (wait, now, job_wait_up_to) = (job.ask.wait, job.ask.now, job.ask.wait_up_to);
    // Its own task even when the caller waits: a caller that goes away mid-restart never leaves it closed.
    let task = tokio::spawn(crate::link::carry(async move {
        let o = job.run().await;
        tracing::info!(session = %o.session, result = o.result, detail = ?o.detail, "a restart ended");
        o
    }));
    let stopped = |e: tokio::task::JoinError| RpcError::internal(format!("the restart stopped: {e}"));
    if wait {
        return Ok(json!(task.await.map_err(stopped)?));
    }
    let mut task = task;
    if let Some(d) = job_wait_up_to
        && let Ok(o) = tokio::time::timeout(d, &mut task).await
    {
        return Ok(json!(o.map_err(stopped)?));
    }
    let when = if now { "now" } else { "once it's idle: if it's you, end your turn now" };
    Ok(json!({"restarting": who, "when": when}))
}

struct Job {
    node: Arc<Node>,
    s: Session,
    tab: String,
    cwd: String,
    harness: String,
    ask: Ask,
    /// Who asked, as the close is made by.
    by: String,
    hold: Hold,
}

/// Why it can't be restarted this moment, if it can't: someone's text in its input line, a prompt showing, or (unless
/// `now`) a turn under way.
pub fn not_safe(s: &Session, now: bool) -> Option<&'static str> {
    if s.meta.input == Some(InputState::Draft) || s.meta.left_says.as_ref().is_some_and(|l| !l.is_empty()) {
        return Some("someone's text is in its input line");
    }
    if s.meta.blocked_prompt().is_some() || s.status() == Status::Blocked {
        return Some("a prompt is waiting for an answer");
    }
    if !now && !matches!(s.status(), Status::Idle | Status::Done) {
        return Some("it's working");
    }
    None
}

impl Job {
    fn outcome(&self, result: &'static str, detail: Option<String>, told: bool) -> Outcome {
        Outcome { session: format!("{}@{}", self.tab, self.node.name), result, detail, told }
    }

    async fn run(self) -> Outcome {
        // The hold goes with the job, and with it the session is shown as it is.
        self.attempt().await
    }

    async fn attempt(&self) -> Outcome {
        let id = self.s.session_id.clone();
        let deadline = Instant::now() + self.ask.idle_within.map_or(SAFE_WITHIN, Duration::from_secs);
        let s = loop {
            match self.node.registry.get(&id).await {
                Some(s) if !s.running() => return self.outcome("skipped", Some("it isn't running".into()), false),
                Some(s) => match not_safe(&s, self.ask.now) {
                    None => break s,
                    Some(why) if Instant::now() >= deadline || self.ask.wait && why != "it's working" => {
                        return self.outcome("skipped", Some(format!("not restarted: {why}")), false);
                    }
                    Some(_) => tokio::time::sleep(Duration::from_secs(2)).await,
                },
                None => return self.outcome("skipped", Some("it ended".into()), false),
            }
        };
        let lost: Vec<BackgroundTask> = s.meta.background.clone().unwrap_or_default();
        let was_working = s.status() == Status::Working;
        self.hold.closing();
        let close = SessionAction::Close { discard_draft: false, force: true };
        if let Err(e) = crate::act::act(&self.node, &id, close, self.ask.why.clone(), self.by.clone(), None).await
            && !closed_within(&self.node, &id).await
        {
            return self.outcome("failed", Some(format!("it couldn't be closed: {}", e.message)), false);
        }
        if !closed_within(&self.node, &id).await {
            return self.outcome("failed", Some("it didn't close within a minute".into()), false);
        }
        // The reason is the asker's words: from this machine's own shell as they are, from anyone else as their
        // message, never as the person's own (sc-10353 review).
        let reason = self.ask.reason.as_deref().map(one_line);
        let line = (was_working || !lost.is_empty()).then(|| match &reason {
            Some(r) if self.by != "-" => {
                let from = fleetlayer_protocol::ext::From { label: self.by.clone(), ..Default::default() };
                crate::deliver::render_message(&from, &told(Some(r), was_working, &lost))
            }
            r => told(r.as_deref(), was_working, &lost),
        });
        let spec = StartSpec {
            tab: Some(self.tab.clone()),
            cwd: Some(self.cwd.clone()),
            harness: Some(self.harness.clone()),
            prompt: line.clone(),
            resume: Some(id.clone()),
            // The model a person moved it to, which the harness would otherwise drop with the process.
            model: crate::kept_model::of(&self.node, &id).await,
            manager: self.s.manager.clone(),
            ..Default::default()
        };
        let why = self.ask.why.clone().or_else(|| self.ask.reason.clone());
        let _resuming = Resuming::new(&id);
        let mut result = crate::start::open(&self.node, spec.clone(), None, why.clone(), None, None).await;
        if let Err(e) = &result
            && !resumed(&self.node, &id).await
        {
            tracing::warn!(session = %id, tab = %self.tab, "resuming a restarted session, trying again: {}", e.message);
            tokio::time::sleep(Duration::from_secs(3)).await;
            result = crate::start::open(&self.node, spec, None, why, None, None).await;
        }
        match result {
            Ok(_) => {
                tracing::info!(session = %id, tab = %self.tab, reason = ?self.ask.reason, "restarted");
                self.outcome("restarted", None, line.is_some())
            }
            Err(_) if resumed(&self.node, &id).await => self.outcome("restarted", None, line.is_some()),
            Err(e) => {
                tracing::error!(session = %id, tab = %self.tab, "a restarted session didn't resume: {}", e.message);
                let detail = format!(
                    "closed, and it didn't resume ({}): fleetlayer session resume {id} --tab {}",
                    e.message, self.tab
                );
                self.outcome("failed", Some(detail), false)
            }
        }
    }
}

/// A reason as one short line: its first line, at most 200 characters.
pub fn one_line(r: &str) -> String {
    r.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default().chars().take(200).collect()
}

/// The line a restarted session is told: why, the background work that stopped, and to carry on.
pub fn told(reason: Option<&str>, was_working: bool, lost: &[BackgroundTask]) -> String {
    let mut line = String::from("Fleetlayer restarted this session");
    if let Some(r) = reason.map(str::trim).filter(|r| !r.is_empty()) {
        line.push_str(&format!(" ({r})"));
    }
    if was_working {
        line.push_str(", cutting its turn short");
    }
    line.push('.');
    if !lost.is_empty() {
        let tasks: Vec<String> = lost
            .iter()
            .map(|t| match t.description.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
                Some(d) => format!("{} `{}`", t.kind, d.chars().take(120).collect::<String>()),
                None => format!("{} {}", t.kind, t.id),
            })
            .collect();
        line.push_str(&format!(
            " Background work that was running didn't survive it, start again what you still need: {}.",
            tasks.join("; ")
        ));
    }
    line.push_str(" Carry on from where you left off.");
    line
}

/// Whether the session `id` stops running within [`CLOSED_WITHIN`].
async fn closed_within(node: &Node, id: &str) -> bool {
    let deadline = Instant::now() + CLOSED_WITHIN;
    loop {
        if !node.registry.get(id).await.is_some_and(|s| s.running()) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

async fn resumed(node: &Node, id: &str) -> bool {
    node.registry.get(id).await.is_some_and(|s| s.running())
}

#[cfg(test)]
#[path = "restart_tests.rs"]
mod tests;
