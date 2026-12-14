//! The account a Claude session starts or resumes on (sc-9546), by the newest `claude.usage` readings the coordinator
//! holds: of the accounts that work and aren't held back or spent, the one with the most room in its week. The node
//! asks before every start and resume (`_fleetlayer.dev/harness/account`) and puts the answer in the agent's
//! environment, so its first request already goes to an account with room; the rotator still moves sessions later.
//!
//! A session that shows Claude Code's usage-limit menu has met its account's limit whatever the readings say yet: its
//! account is counted spent first (as the rotator's `POST /accounts/:id/spent` does), so the choice is another one.
//! Unless the menu is stale: its reset time has passed, or (with no reset time) it was first shown before the account's
//! limit reset and a fresh reading has room. Then the account isn't counted spent and the session carries on there
//! (sc-11562). Nor is it when the menu's reset time is none of the account's windows' while a fresh reading has room:
//! the menu was drawn for another account, and the session is moved to the account with the most room.

use super::core::{AccountState, Coordinator, Deps, SessionInfo};
use super::model::{Counted, Health, LEAVE_SEVEN_DAY, Menu, Ms, Reading, is_spent, menu_is_login, window_pct};

/// The account chosen, and the one the session runs on now when that's known.
#[derive(Debug, Clone, PartialEq)]
pub struct Pick {
    /// The account's slot directory: empty for Claude Code's own sign-in.
    pub slot: String,
    pub id: String,
    pub label: String,
    pub current: Option<String>,
    /// The session already runs on it.
    pub same: bool,
}

/// How full an account's week is, for ranking: the fuller of its week and each model's own week, so an account whose
/// Fable week is nearly gone isn't taken for one with room.
fn fullness(r: Option<&Reading>, now: Ms) -> Option<f64> {
    let r = r?;
    let week = window_pct(r.seven_day.as_ref(), now);
    let models = r.models.iter().flat_map(|m| m.values()).filter_map(|w| window_pct(Some(w), now));
    week.into_iter().chain(models).reduce(f64::max)
}

pub fn label(a: &AccountState, now: Ms) -> String {
    let email = a.account.email.as_deref().unwrap_or("no email known");
    match fullness(a.reading.as_ref(), now) {
        Some(pct) => format!("account {} ({email}, week {pct:.0}%)", a.account.id),
        None => format!("account {} ({email}, no reading yet)", a.account.id),
    }
}

/// The account a Claude session (`session`: its ID, when it has one) is on, by the newest registration the rotator
/// made of it here.
pub fn session_account<'a>(sessions: &'a [SessionInfo], session: &str) -> Option<&'a SessionInfo> {
    sessions.iter().filter(|s| super::claude_session_id(&s.id) == session).max_by_key(|s| s.last_seen)
}

/// An account a session may be put on: its token works, it isn't held back (being removed, or the overflow account
/// before the rest are spent, or not open to this session) and it has room. The overflow account open to the session
/// has room whatever its own week reads: extra usage pays for it (sc-12809).
fn usable(a: &AccountState, now: Ms) -> bool {
    matches!(a.health, Health::Ok { .. })
        && !a.is_retiring
        && (a.overflow_open
            || (!is_spent(a.reading.as_ref(), now, None)
                && fullness(a.reading.as_ref(), now).is_none_or(|p| p < LEAVE_SEVEN_DAY)))
}

/// The choice itself: of the accounts that work, aren't held back (being removed, or the overflow account before the
/// rest are spent) and aren't spent, the one with the least of its week used; one with no reading yet only after every
/// one with a reading, and the overflow account (open to this session) after every other: it spends money. `avoid`
/// is never chosen. Ties go to the lower 5-hour window, then the lower account number.
pub fn choose<'a>(accounts: &'a [AccountState], now: Ms, avoid: Option<&str>) -> Option<&'a AccountState> {
    let usable = accounts.iter().filter(|a| usable(a, now) && Some(a.account.id.as_str()) != avoid);
    let key = |a: &AccountState| {
        let week = fullness(a.reading.as_ref(), now);
        let five = a.reading.as_ref().and_then(|r| window_pct(r.five_hour.as_ref(), now)).unwrap_or(0.0);
        (a.overflow_open, week.is_none(), week.unwrap_or(0.0), five, a.account.id.parse::<u64>().unwrap_or(u64::MAX))
    };
    usable.min_by(|a, b| key(a).partial_cmp(&key(b)).unwrap_or(std::cmp::Ordering::Equal))
}

impl<D: Deps> Coordinator<D> {
    /// The account for a session to start, resume or move on. `limit`: the session shows the usage-limit menu, so its
    /// own account is counted spent and never chosen, unless the menu says otherwise ([`Counted`]):
    ///
    /// - A stale menu (from before the account's limit reset) leaves the account, and the session stays on it while
    ///   it has room (`same`).
    /// - Another account's menu (its reset time is none of the session's account's windows') leaves the account too,
    ///   and the session is moved (never `same`) to the account with the most room, which may be its own: the move
    ///   puts it on a known account whichever one drew the menu. The account whose window does reset then, when one
    ///   does, isn't chosen.
    ///
    /// Err with why when no account has room.
    pub async fn pick(&self, session: Option<&str>, limit: Option<Menu>) -> Result<Pick, String> {
        let current = {
            let st = self.state();
            session.and_then(|s| session_account(&st.sessions, s)).map(|s| s.account_id.clone())
        };
        let mut counted = None;
        if let (Some(menu), Some(id)) = (limit, &current) {
            // As the rotator reports a turn that met the limit: the window that limits it, full, until a reading
            // says otherwise. Published, so every other node's choice leaves it too.
            match self.spent_unless_reset(id, None, menu).await {
                Ok(c) => counted = Some(c),
                Err(e) => tracing::info!(account = %id, "couldn't count the account spent: {}", e.message),
            }
            match counted {
                Some(Counted::Stale) => {
                    tracing::info!(account = %id, "a usage-limit menu from before its account's limit reset: not counted")
                }
                Some(Counted::Elsewhere) => tracing::info!(
                    account = %id,
                    "a usage-limit menu that resets when none of its account's windows do: another account's, not counted"
                ),
                _ => {}
            }
        }
        // As this session's rotator sees it: the overflow account open to it if the person chose it.
        let st = self.state_for(session);
        let stale = counted == Some(Counted::Stale);
        let elsewhere = counted == Some(Counted::Elsewhere);
        let avoid = match counted {
            Some(Counted::Elsewhere) => limit.and_then(|m| menu_owner(&st.accounts, m, current.as_deref())),
            Some(Counted::Stale) => None,
            _ if limit.is_some() => current.as_deref(),
            _ => None,
        };
        // A stale menu's session carries on where it is when its account has room; else it goes where any would.
        let own = current.as_deref().and_then(|id| st.accounts.iter().find(|a| a.account.id == id));
        let own = own.filter(|a| stale && usable(a, st.now));
        let chosen = own.or_else(|| choose(&st.accounts, st.now, avoid)).ok_or_else(|| {
            let full: Vec<String> = st.accounts.iter().map(|a| label(a, st.now)).collect();
            format!(
                "no Claude account here has room ({})",
                if full.is_empty() { "none known".into() } else { full.join("; ") }
            )
        })?;
        let current_label =
            current.as_deref().and_then(|id| st.accounts.iter().find(|a| a.account.id == id)).map(|a| label(a, st.now));
        Ok(Pick {
            slot: chosen.account.slot.clone(),
            id: chosen.account.id.clone(),
            label: label(chosen, st.now),
            same: !elsewhere && current.as_deref() == Some(chosen.account.id.as_str()),
            current: current_label,
        })
    }
}

/// The one account, other than `current`, that a usage-limit menu can be: one of its windows resets when the menu
/// says. None when no account or several can be.
fn menu_owner<'a>(accounts: &'a [AccountState], menu: Menu, current: Option<&str>) -> Option<&'a str> {
    let resets = menu.resets_at?;
    let mut owners = accounts
        .iter()
        .filter(|a| Some(a.account.id.as_str()) != current)
        .filter(|a| menu_is_login(a.reading.as_ref(), resets) == Some(true));
    match (owners.next(), owners.next()) {
        (Some(a), None) => Some(a.account.id.as_str()),
        _ => None,
    }
}
