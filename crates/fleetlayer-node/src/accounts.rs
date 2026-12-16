//! The account a session runs on (sc-9546). Before every start and resume the node asks the plugin whose role is
//! `accounts` for the session's harness (ai-auth for Claude Code) which account to use, and the session manager starts
//! the agent with the variables it answers, so the first request already goes to an account with room. Without this,
//! a new or resumed Claude session started on Claude Code's own sign-in, and when that account was spent its first
//! turn stopped on the usage-limit menu before the account rotator could move it.
//!
//! A session that shows the usage-limit menu anyway (its account filled up mid-turn, and the rotator didn't move it)
//! is moved here: the plugin counts its account spent and names another with room, and the node takes the menu down,
//! closes the session and resumes it by its ID on that account, telling it to carry on. The menu is never answered
//! with anything that spends money (its "Add funds"). When no account has room, the menu stays, as a question.
//!
//! A menu first shown before its account's limit reset is stale (sc-11562): the plugin doesn't count the account spent,
//! and while it has room answers with it (`same`). The node then takes the menu down and tells the session to carry
//! on where it is, without closing it.
//!
//! The node sends the menu's own reset time with the question, read off its limit line (`resets Dec 19, 3am
//! (Pacific/Auckland)`). A menu that resets when none of the session's account's windows do was drawn for another
//! account: the plugin doesn't count the session's account spent, and the session moves to the account with the most
//! room. When the menu first showed is sent only when the node saw it appear: a menu already up when the node started
//! has been up since some time before.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use fleetlayer_protocol::ext::{self, AccountPick, AccountPicked};
use fleetlayer_protocol::link::{SessionAction, StartSpec};

use crate::Node;
use crate::sessions::Session;

/// How long the plugin has to answer: a start waits for it.
const PICK_WITHIN: Duration = Duration::from_secs(10);
/// One move per session in this long: a session that meets the limit again on its new account (a reading that was
/// behind) stays on the menu, as a question, instead of being moved round and round.
const MOVE_EVERY: Duration = Duration::from_secs(30 * 60);
/// How soon a session that stayed, with no account to move to, is tried again: so it carries on within minutes of the
/// first account's reset, the time Needs you's status line gives (sc-12808). A try is a pick, local to the node.
const STAY_RETRY: Duration = Duration::from_secs(5 * 60);
/// How long a move waits for the closed session's tab to go.
const CLOSED_WITHIN: Duration = Duration::from_secs(60);
/// How many times a move tries to resume the session it closed, and how long it waits between tries (sc-12836).
const RESUME_TRIES: u32 = 2;
const RESUME_RETRY_AFTER: Duration = Duration::from_secs(15);
/// After the node restarts, the account coordinator knows no session's account until each session's rotator registers
/// again (it retries every few seconds). How long a menu that was already up then waits for that before the session
/// moves anyway: without its account, a stale menu can't be told from a fresh one, and the session would be closed and
/// resumed for nothing (sc-12836).
const REGISTERED_WITHIN: Duration = Duration::from_secs(3 * 60);
/// The channel a move that couldn't resume its session is told on.
pub const CHANNEL: &str = "accounts";
/// The kind of that event.
pub const RESUME_FAILED: &str = "accounts.resume_failed";

/// What a move says to the session it resumed: it was cut off mid-turn.
pub fn moved_prompt(limit: &str, to: &str) -> String {
    format!(
        "From Fleetlayer: this session's Claude account hit its usage limit ({limit}), so it was moved to {to} and \
         resumed. Carry on where you left off."
    )
}

/// What a session left on a stale menu is told once its own account has room again.
pub fn carry_on_prompt(limit: &str, account: &str) -> String {
    format!(
        "From Fleetlayer: this session's Claude account hit its usage limit ({limit}), and it has room again: \
         {account}. Carry on where you left off."
    )
}

/// A usage-limit menu a session shows: when it first showed, when the node saw that, and when it says its limit
/// resets, when that can be read.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Limit {
    pub shown_at: Option<jiff::Timestamp>,
    pub resets_at: Option<jiff::Timestamp>,
}

/// The account for a session of `harness` to start, resume (`session`) or move on, from the first plugin that chooses
/// accounts for it. `limited`: the session shows the usage-limit menu. None when no plugin does, or it doesn't answer:
/// the session starts as before.
pub async fn pick(node: &Node, harness: &str, session: Option<&str>, limited: Option<Limit>) -> Option<AccountPicked> {
    for p in &node.plugins {
        if !p.roles().await.accounts.is_some_and(|r| r.harnesses.iter().any(|h| h == harness)) {
            continue;
        }
        let Some(peer) = p.peer().await else { continue };
        let ask = AccountPick {
            harness: harness.into(),
            session_id: session.map(str::to_string),
            limited: limited.is_some(),
            limit_shown_at: limited.and_then(|l| l.shown_at),
            limit_resets_at: limited.and_then(|l| l.resets_at),
        };
        match peer.request_within::<_, AccountPicked>(ext::method::HARNESS_ACCOUNT, &ask, PICK_WITHIN).await {
            Ok(a) => return Some(a),
            Err(e) => tracing::warn!(plugin = %p.name(), %harness, "couldn't choose an account: {}", e.message),
        }
    }
    None
}

/// The variables to start a session with: the chosen account's, else none.
pub async fn start_env(
    node: &Node,
    harness: &str,
    session: Option<&str>,
) -> std::collections::BTreeMap<String, String> {
    match pick(node, harness, session, None).await {
        Some(a) if !a.env.is_empty() => {
            tracing::info!(%harness, ?session, account = ?a.account, "starting on the account with the most room");
            a.env
        }
        Some(a) => {
            tracing::info!(%harness, ?session, why = ?a.why, "no account chosen: starting on the default");
            Default::default()
        }
        None => Default::default(),
    }
}

static MOVED: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(Default::default);

/// A session that stayed may be tried again after [`STAY_RETRY`], not [`MOVE_EVERY`].
fn retry_soon(session_id: &str, now: Instant) {
    let mut moved = MOVED.lock().unwrap_or_else(|e| e.into_inner());
    match now.checked_sub(MOVE_EVERY - STAY_RETRY) {
        Some(at) => moved.insert(session_id.to_string(), at),
        None => moved.remove(session_id),
    };
}

/// Whether a session may be moved now, noting the move: once per [`MOVE_EVERY`].
fn may_move(session_id: &str, now: Instant) -> bool {
    let mut moved = MOVED.lock().unwrap_or_else(|e| e.into_inner());
    moved.retain(|_, at| now.duration_since(*at) < MOVE_EVERY);
    if moved.contains_key(session_id) {
        return false;
    }
    moved.insert(session_id.to_string(), now);
    true
}

/// Lets a session be moved again at once: its move was put off, not made.
fn unmark_move(session_id: &str) {
    MOVED.lock().unwrap_or_else(|e| e.into_inner()).remove(session_id);
}

static UNREGISTERED: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(Default::default);

/// Whether a move waits for the session's account to be known: the plugin named none (`current`), and the menu was
/// already up when the node started (no `shown_at`), so this is most likely the first look after a restart, before the
/// session registered again. Waits up to [`REGISTERED_WITHIN`] from the first such look, then the move goes ahead as
/// before (a session with no rotator never registers).
fn wait_for_account(session_id: &str, current: Option<&str>, menu: Limit, now: Instant) -> bool {
    let mut seen = UNREGISTERED.lock().unwrap_or_else(|e| e.into_inner());
    seen.retain(|_, at| now.duration_since(*at) < MOVE_EVERY);
    if current.is_some() || menu.shown_at.is_some() {
        seen.remove(session_id);
        return false;
    }
    let first = *seen.entry(session_id.to_string()).or_insert(now);
    now.duration_since(first) < REGISTERED_WITHIN
}

/// What to do with a session on the usage-limit menu, by the plugin's answer.
#[derive(Debug, PartialEq)]
enum Step {
    /// Close it and resume it on this account.
    Move(String),
    /// The menu was stale and its own account has room: take the menu down and carry on there.
    CarryOn(String),
    /// Leave the menu, as a question.
    Stay,
}

fn step(to: &AccountPicked) -> Step {
    match (&to.account, to.env.is_empty(), to.same) {
        (Some(a), false, false) => Step::Move(a.clone()),
        // Asked with `limited`, the plugin names the session's own account only when the menu is stale.
        (Some(a), _, true) => Step::CarryOn(a.clone()),
        _ => Step::Stay,
    }
}

/// When a usage-limit menu's line (`You've hit your weekly limit · resets Dec 19, 3am (Pacific/Auckland)`) says the
/// limit resets, as of `now`. The line gives the time in the zone in brackets (else this machine's, where Claude Code
/// runs), to the minute at most, without a year, and without a day for a reset within the day (`resets 9pm`): the
/// reset is the one nearest `now` that fits. None for a line that doesn't say.
pub fn menu_resets_at(limit: &str, now: jiff::Timestamp) -> Option<jiff::Timestamp> {
    use jiff::civil::{Date, Time};
    let rest = limit.split_once("resets ")?.1;
    let rest = rest.split(" · ").next()?.trim();
    let (when, tz) = match rest.split_once('(') {
        Some((when, zone)) => (when.trim(), jiff::tz::TimeZone::get(zone.trim_end_matches(')').trim()).ok()?),
        None => (rest, jiff::tz::TimeZone::system()),
    };
    let (day, time) = match when.rsplit_once(", ") {
        Some((day, time)) => (Some(day.trim()), time.trim()),
        None => (None, when),
    };
    let time = time.to_ascii_lowercase().replace(' ', "");
    let (clock, pm) = match (time.strip_suffix("am"), time.strip_suffix("pm")) {
        (Some(c), _) => (c.to_string(), false),
        (_, Some(c)) => (c.to_string(), true),
        _ => return None,
    };
    let (h, m) = match clock.split_once(':') {
        Some((h, m)) => (h.parse::<i8>().ok()?, m.parse::<i8>().ok()?),
        None => (clock.parse::<i8>().ok()?, 0),
    };
    if !(1..=12).contains(&h) {
        return None;
    }
    let time = Time::new(h % 12 + if pm { 12 } else { 0 }, m, 0, 0).ok()?;
    let today = now.to_zoned_datetime(tz.clone()).date();
    let days: Vec<Date> = match day {
        Some(day) => {
            let (month, d) = day.split_once(' ')?;
            let month = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"]
                .iter()
                .position(|m| month.to_ascii_lowercase().starts_with(m))?;
            let d = d.trim().parse::<i8>().ok()?;
            (today.year() - 1..=today.year() + 1).filter_map(|y| Date::new(y, month as i8 + 1, d).ok()).collect()
        }
        None => [today.yesterday().ok(), Some(today), today.tomorrow().ok()].into_iter().flatten().collect(),
    };
    days.into_iter()
        .filter_map(|d| d.to_datetime(time).to_zoned_datetime(tz.clone()).ok().map(|z| z.timestamp()))
        .min_by_key(|t| (t.as_second() - now.as_second()).abs())
}

/// A Claude session shows the usage-limit menu (`limit`, its line), first shown at `shown_at` when the node knows:
/// move it to an account with room, or carry on where it is when the menu is stale, in the background. Nothing for
/// another harness, a session with no tab or folder to resume it in, or one moved lately.
pub fn limit_shown(node: &Arc<Node>, session: &Session, limit: &str, shown_at: Option<jiff::Timestamp>) {
    if session.meta.harness.as_deref().is_some_and(|h| h != "claude") || !session.running() {
        return;
    }
    let (Some(tab), Some(cwd)) = (session.tab().map(str::to_string), session.cwd.clone()) else { return };
    if !may_move(&session.session_id, Instant::now()) {
        return;
    }
    let menu = Limit { shown_at, resets_at: menu_resets_at(limit, jiff::Timestamp::now()) };
    tokio::spawn(move_off(node.clone(), session.clone(), tab, cwd, limit.to_string(), menu));
}

/// Picks the menu's "Stop and wait for limit to reset", which only takes the menu down: the session takes input again.
/// Never an option that spends money.
async fn take_menu_down(node: &Node, s: &Session) {
    let Some(peer) = manager_peer(node, s).await else { return };
    let keys =
        ext::SessionKeys { session_id: s.manager_session_id().to_string(), steps: vec![ext::KeyStep::Key("1".into())] };
    if let Err(e) = peer.request_within::<_, serde_json::Value>(ext::method::SESSION_KEYS, &keys, PICK_WITHIN).await {
        tracing::info!(session = %s.session_id, "couldn't take the usage-limit menu down: {}", e.message);
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
}

async fn move_off(node: Arc<Node>, s: Session, tab: String, cwd: String, limit: String, menu: Limit) {
    let id = s.session_id.clone();
    let Some(to) = pick(&node, "claude", Some(&id), Some(menu)).await else { return };
    if wait_for_account(&id, to.current.as_deref(), menu, Instant::now()) {
        tracing::info!(session = %id, %tab, "a session on a usage-limit menu from before the node started: waiting for its account to be known");
        unmark_move(&id);
        return;
    }
    let account = match step(&to) {
        Step::Move(a) => a,
        Step::CarryOn(a) => return carry_on(&node, &s, &tab, &limit, &a).await,
        Step::Stay => {
            tracing::info!(session = %id, %tab, why = ?to.why, "a session at its usage limit stays: no other account has room");
            retry_soon(&id, Instant::now());
            return;
        }
    };
    tracing::warn!(session = %id, %tab, from = ?to.current, to = %account, "moving a session off its full account");
    // Taken down, the session closes like any idle one.
    take_menu_down(&node, &s).await;
    let why = format!("its account hit its usage limit ({limit}); moving it to {account}");
    // A draft someone typed is never thrown away: the close refuses, and the session stays where it is.
    let close = SessionAction::Close { discard_draft: false, force: true };
    if let Err(e) = crate::act::act(&node, &id, close, Some(why.clone()), "fleetlayer accounts".into(), None).await {
        tracing::warn!(session = %id, %tab, "a session at its usage limit couldn't be closed to move it: {}", e.message);
        return;
    }
    let deadline = tokio::time::Instant::now() + CLOSED_WITHIN;
    while node.registry.get(&id).await.is_some_and(|s| s.running()) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    // The resume asks for the account again (its own start does), and gets the same answer: the old one now counts
    // spent.
    let spec = StartSpec {
        tab: Some(tab.clone()),
        cwd: Some(cwd),
        harness: Some("claude".into()),
        prompt: Some(moved_prompt(&limit, &account)),
        resume: Some(id.clone()),
        model: crate::kept_model::of(&node, &id).await,
        manager: s.manager.clone(),
        ..Default::default()
    };
    // A move never leaves the session closed and unknown: a failed resume is tried again, and one that still fails is
    // told on the `accounts` channel, with how to resume it (sc-12836).
    let resumed = retried(RESUME_TRIES, RESUME_RETRY_AFTER, |attempt| {
        let (node, spec, why, id, tab) = (&node, spec.clone(), why.clone(), &id, &tab);
        async move {
            match crate::start::open(node, spec, None, Some(why), None, None).await {
                Ok(_) => Ok(()),
                // It may be up after all: a start the session manager left open at a start-up screen.
                Err(_) if node.registry.get(id).await.is_some_and(|s| s.running()) => Ok(()),
                Err(e) => {
                    tracing::warn!(session = %id, %tab, attempt, "a session closed to move it didn't resume: {}", e.message);
                    Err(e.message)
                }
            }
        }
    })
    .await;
    let Err(failed) = resumed else {
        tracing::info!(session = %id, %tab, to = %account, "moved a session off its full account");
        // The plane credits the move to the account rotation (sc-12960): the notice names only the session, never an
        // actor or an account.
        match node.link.peer_or_wait(&node.name).await {
            Ok(peer) => {
                let moved = fleetlayer_protocol::link::SessionMoved { session_id: id.clone() };
                peer.notify(fleetlayer_protocol::link::method::SESSION_MOVED, &moved);
            }
            Err(e) => tracing::warn!(session = %id, "couldn't tell the control plane about the move: {}", e.message),
        }
        return;
    };
    tracing::error!(session = %id, %tab, "a session closed to move it couldn't be resumed: {failed}");
    // The tab goes only while names aren't sealed, held to this request (crates/fleetlayer-node/AGENTS.md).
    let published = crate::link::one_request(async {
        let clear = !crate::sealed_names::on_for_request(&node);
        let event = resume_failed(&node.name, &id, clear.then_some((tab.as_str(), failed.as_str())));
        let peer = node.link.peer_or_wait(&node.name).await?;
        peer.request_within::<_, serde_json::Value>(fleetlayer_protocol::link::method::PUBLISH, &event, PICK_WITHIN)
            .await
    })
    .await;
    if let Err(e) = published {
        tracing::warn!(session = %id, "publishing {RESUME_FAILED}: {}", e.message);
    }
}

/// `attempt` up to `tries` times, `after` apart, until one succeeds: the last error when none does.
async fn retried<F, Fut>(tries: u32, after: Duration, mut attempt: F) -> Result<(), String>
where
    F: FnMut(u32) -> Fut,
    Fut: std::future::Future<Output = Result<(), String>>,
{
    let mut failed = String::new();
    for n in 1..=tries {
        if n > 1 {
            tokio::time::sleep(after).await;
        }
        match attempt(n).await {
            Ok(()) => return Ok(()),
            Err(e) => failed = e,
        }
    }
    Err(failed)
}

/// The trouble event for a session a move closed and couldn't resume: on [`CHANNEL`], subject `<session id>@<node>`,
/// with the command that resumes it. `shown` is its tab and the resume's error, left out while names are sealed: the
/// control plane mustn't read a tab then, and the error can name it.
pub fn resume_failed(node: &str, session_id: &str, shown: Option<(&str, &str)>) -> ext::Event {
    let command = format!("fleetlayer session resume {session_id}");
    let (who, error) = match shown {
        Some((tab, error)) => (format!("{tab} on {node} (session {session_id})"), Some(clip(error, 300))),
        None => (format!("Session {session_id} on {node}"), None),
    };
    let why = error.as_deref().map(|e| format!(": {e}")).unwrap_or_default();
    let now = jiff::Timestamp::now();
    ext::Event {
        channel: CHANNEL.into(),
        kind: RESUME_FAILED.into(),
        subject: Some(format!("{session_id}@{node}")),
        at: now,
        // One per move: a session moves once in 30 minutes.
        dedupe_key: Some(format!("{RESUME_FAILED}:{node}:{session_id}:{}", now.as_second() / 60)),
        summary: format!(
            "{who} was closed to move it off its full Claude account, and resuming it failed{why}. It's still closed: \
             resume it with {command}"
        ),
        body: serde_json::json!({
            "severity": "error",
            "node": node,
            "sessionId": session_id,
            "tab": shown.map(|(t, _)| t),
            "error": error,
            "command": command,
        }),
    }
}

/// `s` cut to `n` characters at most.
fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { format!("{}…", s.chars().take(n - 1).collect::<String>()) }
}

/// A stale menu, and the session's own account has room: take the menu down and tell the session to carry on there.
async fn carry_on(node: &Arc<Node>, s: &Session, tab: &str, limit: &str, account: &str) {
    let id = &s.session_id;
    tracing::info!(session = %id, %tab, %account, "a session's usage-limit menu is from before its account reset: carrying on");
    take_menu_down(node, s).await;
    let from = ext::From { label: "Fleetlayer".into(), ..Default::default() };
    let marks = crate::deliver::Marks { queue: true, ..Default::default() };
    if let Err(e) = crate::deliver::send(node, id, &carry_on_prompt(limit, account), from, None, marks).await {
        tracing::warn!(session = %id, %tab, "a session whose account has room again couldn't be told to carry on: {}", e.message);
    }
}

async fn manager_peer(node: &Node, s: &Session) -> Option<fleetlayer_plugin::Peer> {
    node.plugin(s.manager.as_deref()?)?.peer().await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tests of [`may_move`] one at a time: they share its record of moves, and one test's later clock would
    /// otherwise forget another's move halfway through it.
    static MOVES: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
        MOVES.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn a_session_is_moved_once_in_half_an_hour() {
        let _one = one_at_a_time();
        let t = Instant::now();
        assert!(may_move("moved-once", t));
        assert!(!may_move("moved-once", t + Duration::from_secs(60)), "it met the limit again: it stays on the menu");
        assert!(may_move("another", t));
        assert!(may_move("moved-once", t + MOVE_EVERY + Duration::from_secs(1)));
    }

    #[test]
    fn a_session_that_stayed_is_tried_again_within_minutes() {
        let _one = one_at_a_time();
        let t = Instant::now() + MOVE_EVERY;
        assert!(may_move("stayed", t));
        retry_soon("stayed", t);
        assert!(!may_move("stayed", t + STAY_RETRY - Duration::from_secs(1)), "not straight away");
        assert!(may_move("stayed", t + STAY_RETRY + Duration::from_secs(1)), "but well before MOVE_EVERY");
    }

    fn picked(account: Option<&str>, env: bool, same: bool) -> AccountPicked {
        AccountPicked {
            env: if env {
                [("CLAUDE_SECURESTORAGE_CONFIG_DIR".to_string(), "/a/3".to_string())].into()
            } else {
                [].into()
            },
            account: account.map(str::to_string),
            same,
            ..Default::default()
        }
    }

    #[test]
    fn a_stale_menu_on_an_account_with_room_carries_on_there_else_it_moves_or_stays() {
        let a = "account 3 (b@example.com, week 0%)";
        assert_eq!(step(&picked(Some(a), true, true)), Step::CarryOn(a.into()), "its own account: no move");
        assert_eq!(step(&picked(Some(a), false, true)), Step::CarryOn(a.into()), "Claude Code's own sign-in");
        assert_eq!(step(&picked(Some(a), true, false)), Step::Move(a.into()));
        assert_eq!(step(&picked(None, false, false)), Step::Stay, "no account has room");
        assert_eq!(step(&picked(Some(a), false, false)), Step::Stay);
    }

    #[test]
    fn a_session_whose_account_has_room_again_is_told_to_carry_on() {
        let p = carry_on_prompt("You've hit your weekly limit · resets Dec 13", "account 3 (b@example.com, week 0%)");
        assert!(p.contains("has room again: account 3") && p.contains("Carry on"), "{p}");
    }

    #[test]
    fn a_limit_menu_says_when_its_limit_resets() {
        let t = |s: &str| s.parse::<jiff::Timestamp>().expect("a time");
        let now = t("2026-12-13T19:28:11Z");
        let at = |line: &str| menu_resets_at(line, now);
        // Dec 19, 3am in Auckland (UTC+13): the 18th, 14:00 UTC.
        assert_eq!(
            at("You've hit your weekly limit · resets Dec 19, 3am (Pacific/Auckland)"),
            Some(t("2026-12-18T14:00:00Z"))
        );
        assert_eq!(at("You've hit your weekly limit · resets Dec 9, 1am (UTC)"), Some(t("2026-12-09T01:00:00Z")));
        // A reset within the day: the nearest that fits. With what Claude Code adds after it.
        assert_eq!(
            at("You've hit your weekly limit · resets 4pm (UTC) · out of usage credits"),
            Some(t("2026-12-13T16:00:00Z"))
        );
        assert_eq!(at("You've hit your 5-hour limit · resets 9:30pm (UTC)"), Some(t("2026-12-13T21:30:00Z")));
        assert_eq!(at("You've hit your 5-hour limit · resets 12am (UTC)"), Some(t("2026-12-14T00:00:00Z")));
        // Over the new year.
        let jan = menu_resets_at("You've hit your weekly limit · resets Jan 2, 1am (UTC)", now);
        assert_eq!(jan, Some(t("2027-01-02T01:00:00Z")));
        assert_eq!(at("You've hit your weekly limit"), None);
        assert_eq!(at("You've hit your weekly limit · resets soon (UTC)"), None);
        assert_eq!(at("You've hit your weekly limit · resets Dec 19, 3am (Nowhere/Atlantis)"), None);
    }

    #[test]
    fn a_menu_up_before_a_restart_waits_a_while_for_its_sessions_account() {
        let t = Instant::now();
        let at_start = Limit::default();
        let seen = Limit { shown_at: Some(jiff::Timestamp::now()), ..Default::default() };
        // The first looks after the restart: the coordinator doesn't know the account yet (sc-12836).
        assert!(wait_for_account("restarted", None, at_start, t));
        assert!(wait_for_account("restarted", None, at_start, t + Duration::from_secs(60)));
        // A session that never registers (no rotator) moves as before, once the wait is over.
        assert!(!wait_for_account("restarted", None, at_start, t + REGISTERED_WITHIN));
        // Its account known, or a menu the node saw appear: no wait.
        assert!(!wait_for_account("known", Some("account 2"), at_start, t));
        assert!(!wait_for_account("fresh", None, seen, t));
    }

    #[test]
    fn a_move_put_off_can_be_made_on_the_next_look() {
        let _one = one_at_a_time();
        let t = Instant::now();
        assert!(may_move("put-off", t));
        unmark_move("put-off");
        assert!(may_move("put-off", t + Duration::from_secs(2)), "nothing was moved: the next look may move it");
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_resume_is_tried_again_once() {
        crate::test_watchdog::watch();
        let mut calls = vec![];
        let r = retried(RESUME_TRIES, RESUME_RETRY_AFTER, |n| {
            calls.push((n, tokio::time::Instant::now()));
            async move {
                if n == 1 { Err("the agent started, but its screen never showed it ready".into()) } else { Ok(()) }
            }
        })
        .await;
        assert_eq!(r, Ok(()));
        assert_eq!(calls.len(), 2);
        assert!(calls[1].1 - calls[0].1 >= RESUME_RETRY_AFTER, "the second try waits a moment");

        let mut tries = 0;
        let r = retried(RESUME_TRIES, RESUME_RETRY_AFTER, |n| {
            tries += 1;
            async move { Err(format!("try {n} failed")) }
        })
        .await;
        assert_eq!(r, Err("try 2 failed".into()), "the last error is the one told");
        assert_eq!(tries, RESUME_TRIES);
    }

    #[test]
    fn a_session_left_closed_is_told_as_trouble_with_how_to_resume_it() {
        let e = resume_failed("agents", "fe3c0000", Some(("talira worker", "its screen never showed it ready")));
        assert_eq!((e.channel.as_str(), e.kind.as_str()), (CHANNEL, RESUME_FAILED));
        assert_eq!(e.subject.as_deref(), Some("fe3c0000@agents"));
        assert_eq!(e.body["severity"], "error", "trouble: someone hears it even with no subscriber");
        assert_eq!(e.body["command"], "fleetlayer session resume fe3c0000");
        assert!(e.summary.starts_with("talira worker on agents (session fe3c0000)"), "{}", e.summary);
        assert!(
            e.summary.contains("never showed it ready") && e.summary.ends_with("fleetlayer session resume fe3c0000")
        );
        assert!(e.dedupe_key.as_deref().is_some_and(|k| k.starts_with("accounts.resume_failed:agents:fe3c0000:")));

        // With names sealed, the control plane reads no tab, nor an error that could name it.
        let sealed = resume_failed("agents", "fe3c0000", None);
        assert!(!sealed.summary.contains("talira") && sealed.summary.starts_with("Session fe3c0000 on agents"));
        assert_eq!(sealed.body["tab"], serde_json::Value::Null);
        assert_eq!(sealed.body["error"], serde_json::Value::Null);
        assert!(clip(&"x".repeat(400), 300).chars().count() == 300);
    }

    #[test]
    fn the_moved_session_is_told_to_carry_on() {
        let p = moved_prompt("You've hit your weekly limit · resets Dec 9", "account 4 (c@example.com, week 21%)");
        assert!(p.contains("moved to account 4") && p.contains("Carry on"), "{p}");
    }
}
