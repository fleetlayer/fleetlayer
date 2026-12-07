//! A person's model change for a running session (`SessionAction::SetModel`, `POST /v1/sessions/model`), through
//! the agent's own model menu, as the person would in its terminal. Claude Code only.
//!
//! Typing `/model opus` as one line would switch too, but Claude Code saves a model chosen that way as the default
//! for every new session on the machine (seen on 2.1.337: "Set model to Opus 5.5 and saved as your default for new
//! sessions"). So this opens the menu (`/model`), moves to the model's row, and presses the menu's own key for "this
//! session only" (`s`), which leaves the default alone:
//!
//! ```text
//!   Select model
//!   Your pick is the default for new sessions. For other models, use --model.
//!     1. Default (recommended)  Opus 5.5 · Best for everyday, complex tasks
//!     2. Opus                   Opus 5.5 · Best for everyday, complex tasks
//!   ❯ 3. Fable ✔                Fable 5.2 · Most capable for your hardest and longest-running tasks
//!     4. Sonnet                 Sonnet 5.5 · Efficient for routine tasks
//!     5. Haiku                  Haiku 5.5 · Fastest for quick answers
//!   ◐ Medium effort (default) ←/→ to adjust
//!   ↑/↓ to navigate · s to use this session only · Enter to save · Esc to cancel
//! ```
//!
//! While the conversation is still cached for its model, Claude Code then asks once ("Switch model? … 1. Yes, switch
//! to Opus 5.5 / 2. No, go back"): that one is confirmed, since switching is what the person asked for. Anything else
//! it asks is left unanswered: the menu is closed again with Esc, the model stays as it was, and the person is told
//! what it asked. The menu opens while the agent works too; the reply in flight finishes on the old model.
//!
//! Every key goes only after a fresh read of the screen shows the menu it's meant for, and Esc only while a menu
//! shows (in a working session with no menu, Esc would stop its turn).

use std::time::Duration;

use fleetlayer_protocol::ext::{self, KeyStep, SessionModel};
use fleetlayer_protocol::rpc::RpcError;
use serde_json::Value;

use super::{Progress, busy, in_time, menu_showing, parse_menu, screen, type_in, why};
use crate::Node;
use crate::sessions::Session;

/// One row of Claude Code's model menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Row {
    /// What the menu calls it: `Opus`, `Default (recommended)`.
    pub label: String,
    /// The model the row stands for: `Opus 5.5`.
    pub name: String,
    /// The session is on it now (`✔`).
    pub current: bool,
}

/// Claude Code's model menu as it shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Picker {
    pub rows: Vec<Row>,
    /// The row the cursor is on.
    pub cursor: usize,
    /// It offers a key that switches this session alone.
    pub session_only: bool,
}

/// The line that makes a screen the model menu, and the words of its this-session-only key.
const TITLE: &str = "Select model";
const SESSION_ONLY: &str = "s to use this session only";
/// The confirmation Claude Code asks while the conversation is cached for the current model.
const CONFIRM: &str = "Switch model?";

/// The model menu on a Claude Code screen (plain text), if it shows.
pub(crate) fn read_picker(screen: &str) -> Option<Picker> {
    let lines: Vec<&str> = screen.lines().collect();
    let title = lines.iter().rposition(|l| l.trim() == TITLE)?;
    let (mut rows, mut cursor) = (vec![], None);
    for l in &lines[title + 1..] {
        let t = l.trim_start();
        let (here, t) = match t.strip_prefix('❯') {
            Some(rest) => (true, rest.trim_start()),
            None => (false, t),
        };
        let Some((num, rest)) = t.split_once(". ") else {
            // The rows are together: the first other line after them ends them.
            if rows.is_empty() { continue } else { break }
        };
        if num.parse::<u32>().ok() != Some(rows.len() as u32 + 1) {
            if rows.is_empty() { continue } else { break }
        }
        // `Fable ✔                Fable 5.2 · Most capable…`: the label, a gap, the model and what it's for.
        let (label, about) = rest.trim().split_once("  ")?;
        let (label, current) = match label.trim().strip_suffix('✔') {
            Some(l) => (l.trim(), true),
            None => (label.trim(), false),
        };
        let name = about.trim().split(" · ").next().unwrap_or("").trim();
        if label.is_empty() || name.is_empty() {
            return None;
        }
        if here {
            cursor = Some(rows.len());
        }
        rows.push(Row { label: label.to_string(), name: name.to_string(), current });
    }
    let session_only = lines[title..].iter().any(|l| l.contains(SESSION_ONLY));
    Some(Picker { rows, cursor: cursor?, session_only })
}

/// The row for `model` (a `capabilities.model.models` value: `opus`), by the menu's own label.
fn row_for(p: &Picker, model: &str) -> Option<usize> {
    p.rows.iter().position(|r| r.label.eq_ignore_ascii_case(model))
}

/// Whether the screen shows Claude Code's "Switch model?" confirmation for `name`, its cursor on Yes.
fn confirm_showing(screen: &str, name: &str) -> bool {
    let menu = parse_menu(screen);
    let yes = format!("Yes, switch to {name}");
    screen.lines().any(|l| l.trim() == CONFIRM)
        && menu.first().is_some_and(|o| o.n == 1 && o.label == yes)
        && screen.lines().any(|l| l.trim_start().strip_prefix('❯').is_some_and(|r| r.trim() == format!("1. {yes}")))
}

/// What a menu on the screen asks, for the person: its lines down to its last option, in one line.
fn asked(screen: &str) -> String {
    let lines: Vec<&str> = screen.lines().map(str::trim).collect();
    let rule = |l: &str| l.chars().count() >= 8 && l.chars().all(|c| matches!(c, '─' | '▔' | '╌'));
    let last = lines.iter().rposition(|l| !l.is_empty() && !rule(l)).unwrap_or(0);
    let top = lines[..last].iter().rposition(|l| rule(l)).map_or(0, |i| i + 1);
    let said: Vec<&str> = lines[top..=last].iter().copied().filter(|l| !l.is_empty()).collect();
    said.join(" / ").chars().take(400).collect()
}

/// How long the menu, and then its outcome, may take to show.
const SHOW_WAIT: Duration = Duration::from_millis(if cfg!(test) { 600 } else { 5000 });
const READ_EVERY: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 300 });

async fn press(peer: &fleetlayer_plugin::Peer, session: &Session, steps: Vec<KeyStep>) -> Result<(), RpcError> {
    let keys = ext::SessionKeys { session_id: session.manager_session_id().to_string(), steps };
    peer.request_within::<_, Value>(ext::method::SESSION_KEYS, &keys, Duration::from_secs(10)).await?;
    Ok(())
}

/// Close whatever menu shows with Esc, at most a few times, each only after a read that shows one. True when no menu
/// shows at the end.
async fn close_menu(peer: &fleetlayer_plugin::Peer, session: &Session) -> bool {
    for _ in 0..3 {
        let Ok(shown) = screen(peer, session.manager_session_id(), false).await else { return false };
        // Only a menu of the model change: its menu, or the confirmation it leads to. Any other menu is someone
        // else's question, and Esc would answer it.
        if read_picker(&shown).is_none() && !shown.lines().any(|l| l.trim() == CONFIRM) {
            return !menu_showing(&shown);
        }
        if press(peer, session, vec![KeyStep::Key("esc".into())]).await.is_err() {
            return false;
        }
        tokio::time::sleep(READ_EVERY).await;
    }
    false
}

/// Move `session` to `model` for this session only. `(true, model)` when it changed, `(false, model)` when it was on
/// it already.
pub(super) async fn set_model(
    node: &Node,
    peer: &fleetlayer_plugin::Peer,
    roles: &ext::SessionManagerRole,
    session: &Session,
    model: &str,
    deadline: std::time::Instant,
) -> Result<(bool, SessionModel), RpcError> {
    let name = session.name();
    let name: &str = &name;
    let harness = session.meta.harness.as_deref().unwrap_or("unknown");
    if !roles.keys {
        return Err(RpcError::refused(format!("{name}'s session manager can't type into its sessions")));
    }
    let Some(offered) = session.capabilities().model else {
        return Err(RpcError::refused(format!(
            "{name} runs {harness}, whose model Fleetlayer can't change while it runs: start or resume it with \
             another model"
        )));
    };
    let model = model.trim();
    let list = || offered.models.iter().map(|m| m.value.as_str()).collect::<Vec<_>>().join(", ");
    let Some(option) = offered.models.iter().find(|m| m.value.eq_ignore_ascii_case(model)) else {
        let shown: String = model.chars().filter(|c| !c.is_control()).take(60).collect();
        return Err(RpcError::refused(format!("{shown} isn't a model {name} can be moved to: {}", list())));
    };
    // `/model`, typed like any slash command: only at an empty input line, with no prompt or menu showing, and Enter
    // only once it reads back. While it works too: Claude Code opens its menus then.
    let progress = Progress::default();
    type_in(node, peer, session, "/model", true, deadline, None, &progress, None, &[]).await?;
    // The menu, once it shows.
    let until = std::time::Instant::now() + SHOW_WAIT;
    let picker = loop {
        tokio::time::sleep(READ_EVERY).await;
        let shown = screen(peer, session.manager_session_id(), false).await?;
        if let Some(p) = read_picker(&shown) {
            break p;
        }
        if std::time::Instant::now() > until {
            return Err(why(
                "state_unknown",
                busy(format!(
                    "{name} didn't show its model menu after /model was typed, so nothing more was pressed: look at \
                     the session"
                )),
            ));
        }
    };
    // From here every way out closes the menu first.
    let leave = |e: RpcError| async move {
        if !close_menu(peer, session).await {
            tracing::warn!(session = %session.session_id, "the model menu may still be open");
        }
        Err(e)
    };
    if !picker.session_only {
        return leave(RpcError::refused(format!(
            "{name}'s model menu has no key for this session only, and choosing there would change the default for \
             every new session: its model was left as it is (Fleetlayer knows Claude Code 2.1.337's menu)"
        )))
        .await;
    }
    let Some(target) = row_for(&picker, &option.value) else {
        let has = picker.rows.iter().map(|r| r.label.as_str()).collect::<Vec<_>>().join(", ");
        return leave(RpcError::refused(format!(
            "{name}'s model menu doesn't offer {}: it offers {has}. Its model was left as it is",
            option.name
        )))
        .await;
    };
    let row = picker.rows[target].clone();
    let now = |row: &Row| SessionModel {
        name: row.name.clone(),
        // Its ID as the harness plugin reported it, when that's this same model.
        id: session.meta.model.as_ref().filter(|m| m.name == row.name).and_then(|m| m.id.clone()),
        value: Some(option.value.clone()),
    };
    if row.current {
        return match close_menu(peer, session).await {
            true => Ok((false, now(&row))),
            false => Err(why("state_unknown", busy(format!("{name}'s model menu didn't close: look at the session")))),
        };
    }
    if let Err(e) = in_time(deadline, name) {
        return leave(why("deadline", e)).await;
    }
    // To its row, then a read that shows the cursor there.
    if target != picker.cursor {
        let key = if target > picker.cursor { "down" } else { "up" };
        let steps = vec![KeyStep::Key(key.into()); target.abs_diff(picker.cursor)];
        if let Err(e) = press(peer, session, steps).await {
            return leave(e).await;
        }
    }
    let until = std::time::Instant::now() + SHOW_WAIT;
    loop {
        tokio::time::sleep(READ_EVERY).await;
        let shown = screen(peer, session.manager_session_id(), false).await?;
        match read_picker(&shown) {
            Some(p) if p.cursor == target && p.rows.get(target) == Some(&row) && p.session_only => break,
            _ if std::time::Instant::now() > until => {
                return leave(why(
                    "screen_changed",
                    busy(format!(
                        "{name}'s model menu didn't read as expected with {} selected, so nothing was chosen",
                        row.label
                    )),
                ))
                .await;
            }
            _ => {}
        }
    }
    // This session only.
    if let Err(e) = press(peer, session, vec![KeyStep::Text("s".into())]).await {
        return leave(e).await;
    }
    let set = format!("Set model to {}", row.name);
    let until = std::time::Instant::now() + SHOW_WAIT * 2;
    let (mut confirmed, mut other) = (false, 0);
    loop {
        tokio::time::sleep(READ_EVERY).await;
        let shown = screen(peer, session.manager_session_id(), false).await?;
        let menu = menu_showing(&shown);
        if !menu && read_picker(&shown).is_none() {
            // The menu is gone. Claude Code says what it did; mid-turn only for a moment, so its harness plugin's
            // word counts too.
            let said = shown.lines().any(|l| l.contains(&set));
            let reported = node.registry.get(&session.session_id).await.and_then(|s| s.meta.model);
            if said || reported.is_some_and(|m| m.name == row.name) {
                return Ok((true, now(&row)));
            }
        } else if confirm_showing(&shown, &row.name) {
            if !confirmed {
                confirmed = true;
                if let Err(e) = press(peer, session, vec![KeyStep::Key("enter".into())]).await {
                    return leave(e).await;
                }
            }
        } else if menu && read_picker(&shown).is_none() {
            // It asks something else (a model that draws on usage credits, or a prompt of the agent's that showed in
            // the same moment): the person's to answer, in its terminal. Read twice, so a screen caught half drawn
            // isn't taken for a question. Nothing is pressed: Esc there would answer it.
            other += 1;
            if other >= 2 {
                return Err(RpcError::refused(format!(
                    "{name} asked something before switching to {}, which Fleetlayer doesn't answer for you ({}). \
                     It's still showing: answer it in its terminal",
                    row.name,
                    asked(&shown)
                )));
            }
            continue;
        }
        other = 0;
        if std::time::Instant::now() > until || std::time::Instant::now() > deadline {
            return leave(why(
                "state_unknown",
                busy(format!(
                    "{name} didn't say it switched to {} in time: look at the session to see which model it's on",
                    row.name
                )),
            ))
            .await;
        }
    }
}
