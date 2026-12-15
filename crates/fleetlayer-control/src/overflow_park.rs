//! Parking a session on the overflow account that it isn't open to (sc-13039, `docs/usage.md`, "An overflow
//! account"). Once its own subscription is spent, the overflow account pays with extra usage, and Claude Code spends it
//! without asking: no usage-limit menu comes up. The rotator moves a session off it only when another account has room,
//! and the cap (`overflow_cap.rs`) only stops sessions moving on. So a session already on it, when every account is
//! spent, kept spending whether it was chosen or not, and whatever the cap said.
//!
//! The usage pause check (`pausing.rs`) parks such a session the way it pauses a tiered one: told, its turn
//! interrupted, its messages held by its node, until it may go on. It's parked while all of these hold:
//!
//! - its node says it's on the overflow account (`<h>.sessions`, that node's own reading about its own sessions);
//! - the hub says the account is past its own limit (a window at 100% in its `<h>.usage` reading), so it's spending;
//! - the account isn't open to it: the cap has closed it, or nobody chose the session (`overflow::chosen`);
//! - no other account has room by the rotator's own measure (the week under 98% and five hours under 90%, by the hub's
//!   readings), so the rotator can't move it.
//!
//! It goes on when any of them stops holding: then it's moved, chosen, reopened, or its account reset. Only the hub's
//! readings, the session's own node's and the control plane's choice count, so nothing a session or another machine
//! publishes keeps a session running.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::App;
use crate::overflow::Chosen;

/// The rotator leaves an account whose week reaches this (ai-auth `LEAVE_SEVEN_DAY`)...
const LEAVE_SEVEN_DAY: f64 = 98.0;
/// ...or whose five hours reach this (`LEAVE_FIVE_HOUR`).
const LEAVE_FIVE_HOUR: f64 = 90.0;
/// Past its own limit: what's used from here on is extra usage.
const SPENT: f64 = 100.0;
const DAY: i64 = 24 * 60 * 60 * 1000;
/// The hub polls every account every five minutes: an account it hasn't read in this long isn't one it holds now
/// (signed out, removed, a slot dropped), so it's no room, whatever its last reading's passed reset says.
const FRESH: i64 = 20 * 60 * 1000;

/// Why a session is parked, for its notice and the event.
#[derive(Debug, Clone, PartialEq)]
pub struct Park {
    pub harness: String,
    /// "the overflow account's daily cap has closed it" or "it isn't open to this session".
    pub why: String,
}

struct Row {
    kind: String,
    key: String,
    node: String,
    at: i64,
    data: Value,
}

/// A window's use (`{pct, resetsAt}`), counting one whose reset has passed as empty.
fn window(w: &Value, now: i64) -> f64 {
    let reset = w["resetsAt"].as_str().and_then(|t| t.parse::<jiff::Timestamp>().ok());
    if reset.is_some_and(|r| r.as_millisecond() <= now) {
        return 0.0;
    }
    w["pct"].as_f64().unwrap_or(0.0)
}

/// Whether a `<h>.usage` reading says the account is past its own limit.
fn spending(data: &Value, now: i64) -> bool {
    window(&data["fiveHour"], now) >= SPENT || window(&data["sevenDay"], now) >= SPENT
}

/// Whether a `<h>.usage` reading leaves room the rotator would move a session to.
fn room(data: &Value, now: i64) -> bool {
    window(&data["fiveHour"], now) < LEAVE_FIVE_HOUR && window(&data["sevenDay"], now) < LEAVE_SEVEN_DAY
}

/// The sessions to park now, by `(node, session ID)`.
pub async fn parks(
    app: &App,
    tenant: &str,
    now: i64,
    chosen: &Chosen,
) -> anyhow::Result<BTreeMap<(String, String), Park>> {
    let rows: Vec<(String, String, String, i64, String)> = sqlx::query_as(
        "SELECT kind, key, node, at, data FROM readings WHERE tenant = ?
         AND (kind LIKE '%.overflow' OR kind LIKE '%.usage' OR kind LIKE '%.sessions' OR kind LIKE '%.token_health')",
    )
    .bind(tenant)
    .fetch_all(&app.db)
    .await?;
    let rows: Vec<Row> = rows
        .into_iter()
        .filter_map(|(kind, key, node, at, data)| {
            Some(Row { kind, key, node, at, data: serde_json::from_str(&data).ok()? })
        })
        .collect();
    let harnesses: BTreeSet<&str> = rows.iter().filter_map(|r| r.kind.strip_suffix(".overflow")).collect();
    let mut out = BTreeMap::new();
    for h in harnesses {
        let (overflow, usage, sessions) = (format!("{h}.overflow"), format!("{h}.usage"), format!("{h}.sessions"));
        let health = format!("{h}.token_health");
        // Every account a machine named as the overflow account in the last day, judged by that machine's own usage
        // readings. Any machine may send the kind: one naming no account, or another one, only adds what's parked.
        // (Two machines naming one at all closes it: the cap.)
        let named: BTreeSet<(&str, &str)> = rows
            .iter()
            .filter(|r| r.kind == overflow && r.at > now - DAY)
            .filter_map(|r| Some((r.node.as_str(), r.data["account"].as_str()?)))
            .collect();
        let capped = crate::overflow_cap::closed(app, tenant, h).await?;
        for (hub, account) in named {
            let hubs = |r: &&Row| r.kind == usage && r.node == hub;
            let Some(own) = rows.iter().filter(hubs).find(|r| r.key == account) else { continue };
            // Room the rotator could move a session to: read by the hub lately, its token working and not limited by
            // the hub's last check (hosted audit: an old reading's passed reset reads as empty for good).
            let movable = |r: &&Row| {
                r.key != account
                    && r.at > now - FRESH
                    && room(&r.data, now)
                    && !rows.iter().any(|t| {
                        t.kind == health
                            && t.node == hub
                            && t.key == r.key
                            && (t.data["ok"] == false || t.data["limited"] == true)
                    })
            };
            if !spending(&own.data, now) || rows.iter().filter(hubs).any(|r| movable(&r)) {
                continue;
            }
            park_on(&rows, &sessions, account, h, capped, chosen, &mut out);
        }
    }
    Ok(out)
}

/// Park every session a node says is on `account` that may not spend on it.
fn park_on(
    rows: &[Row],
    sessions: &str,
    account: &str,
    h: &str,
    capped: bool,
    chosen: &Chosen,
    out: &mut BTreeMap<(String, String), Park>,
) {
    for r in rows.iter().filter(|r| r.kind == sessions && r.key == account) {
        for id in r.data["sessions"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if !capped && chosen.has(&r.node, id) {
                continue;
            }
            let why = if capped {
                "the overflow account's daily cap has closed it"
            } else {
                "nobody chose this session to spend extra usage"
            };
            out.insert((r.node.clone(), id.to_string()), Park { harness: h.to_string(), why: why.to_string() });
        }
    }
}

#[cfg(test)]
#[path = "overflow_park_tests.rs"]
mod tests;
