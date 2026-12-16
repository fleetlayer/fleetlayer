//! Needs you's `limits` item (sc-13059): on a fleet whose overflow account carries on only the sessions someone chose
//! (`usage.overflow.sessions: chosen`), the sessions stopped at their usage limit once every account is spent, when the
//! overflow account could still pay for them with its extra usage. It's the only usage-limit case that asks a person
//! anything, and only because it costs money: the overflow account's own subscription is used like any other's, and
//! the rest of the time the sessions wait for an account to reset, which Overview and Sessions say (sc-12808).
//!
//! The item lists the waiting sessions; the person ticks the ones that should keep working now
//! (`POST /v1/todo/<id>/overflow`), which chooses them for the overflow account as `fleetlayer session overflow` does.
//! Only a person ticks (a device, or the dashboard acting for its signed-in person), and only an admin: it's the
//! organisation's money. An agent's choice still goes through `spend` on the session, as before. The item goes by
//! itself once no unchosen session waits or the account can't pay; its admins' phones hear of it once when it comes.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use serde_json::{Value, json};

use crate::api::{ApiResult, Speak, internal};
use crate::{App, DEFAULT_TENANT};

/// The event its admins' phones hear when the choice first comes up (`push.rs`).
pub const KIND: &str = "usage.overflow_choose";

/// Each tenant's latest usage pools by harness, as the usage check last read them (`events`): Needs you reads these
/// rather than the trend's history, which costs three history reads, on every list and every badge count.
static POOLS: Mutex<Option<HashMap<String, Value>>> = Mutex::new(None);

fn remember(tenant: &str, harness: &str, pool: &Value) {
    let mut pools = POOLS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let fleets = pools.get_or_insert_with(HashMap::new).entry(tenant.to_string()).or_insert_with(|| json!({}));
    fleets[harness] = pool.clone();
}

/// The tenant's pools by harness: those remembered, else the trend read once (before the first usage check).
async fn pools(app: &App, tenant: &str, now: i64) -> anyhow::Result<Value> {
    let known =
        POOLS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref().and_then(|p| p.get(tenant).cloned());
    if let Some(p) = known {
        return Ok(p);
    }
    let fleets = crate::usage::current(app, tenant, now).await?["fleets"].clone();
    for (harness, pool) in fleets.as_object().into_iter().flatten() {
        remember(tenant, harness, pool);
    }
    Ok(fleets)
}

/// The usage-limit menu's sessions, per harness, oldest first: `{node, sessionId, tab, chosen, at}`.
fn waiting(sessions: &[(String, Value)], chosen: &crate::overflow::Chosen) -> BTreeMap<String, Vec<Value>> {
    let mut out: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for (node, s) in sessions {
        let meta = &s["meta"];
        let live = s["ended"].is_null() && meta["running"] != json!(false);
        if !live || !fleetlayer_protocol::ext::is_usage_limit_prompt(&meta["prompt"]) {
            continue;
        }
        let id = s["sessionId"].as_str().unwrap_or_default();
        let at =
            meta["prompt"]["at"].as_str().and_then(|t| t.parse::<jiff::Timestamp>().ok()).map(|t| t.as_millisecond());
        let harness = meta["harness"].as_str().unwrap_or("claude").to_string();
        // The node names its harness: only a plain name (as the push requires) reaches a screen.
        if !crate::overflow_cap::plain_harness(&harness) {
            continue;
        }
        out.entry(harness).or_default().push(json!({"node": node, "sessionId": id,
            "tab": meta["tab"].as_str().filter(|t| !t.is_empty()).unwrap_or(id), "chosen": chosen.has(node, id),
            "at": at.unwrap_or(0)}));
    }
    for list in out.values_mut() {
        list.sort_by_key(|s| (s["at"].as_i64().unwrap_or(0), s["tab"].as_str().map(str::to_string)));
    }
    out
}

/// The overflow account of `pool` when it can pay now: its extra usage on and under its monthly limit, and the daily
/// cap not reached. By then its own subscription is spent too, or its sessions wouldn't be waiting.
fn payer(pool: &Value, capped: bool) -> Option<&Value> {
    let o = &pool["overflow"];
    (o["ready"] == json!(true) && !capped && o["email"].is_string()).then_some(o)
}

/// "Claude", "Codex".
fn title_of(harness: &str) -> String {
    let mut c = harness.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

/// The status line's words (`out_of_usage.rs` on the dashboard), with the time in UTC: each screen writes its own
/// clock from `roomAt`.
pub fn headline(harness: &str, waiting: usize, room_at: Option<i64>, now: i64) -> String {
    let name = title_of(harness);
    let (n, is) = if waiting == 1 { ("1 session".to_string(), "is") } else { (format!("{waiting} sessions"), "are") };
    match room_at.filter(|at| *at > now + 60_000) {
        Some(at) => {
            let m = ((at - now) + 30_000) / 60_000;
            let (k, unit) = match m {
                0..=59 => (m.max(1), "minute"),
                60..=2159 => ((m + 30) / 60, "hour"),
                _ => ((m + 720) / 1440, "day"),
            };
            let clock =
                jiff::Timestamp::from_millisecond(at).map(|t| t.strftime("%H:%M UTC").to_string()).unwrap_or_default();
            format!(
                "{name} usage is back at {clock}, in {k} {unit}{}. {n} {is} waiting for it.",
                if k == 1 { "" } else { "s" }
            )
        }
        None => format!("{n} {is} waiting for {name} usage."),
    }
}

/// Whether `handle` is one of the tenant's admins.
async fn admin(app: &App, tenant: &str, handle: &str) -> bool {
    let Ok(fleet) = app.authz.fleet(&app.db).await else { return false };
    fleet.tenant(tenant).and_then(|t| t.people.get(handle)).is_some_and(|p| p.role == "admin")
}

/// The items for `handle`: none unless the fleet chooses sessions for its overflow account, a session waits at its
/// usage limit, `handle` is an admin and the account can pay.
pub async fn items(app: &App, tenant: &str, handle: &str) -> Vec<Value> {
    match try_items(app, tenant, handle).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("listing the sessions that could use the overflow account: {e:#}");
            vec![]
        }
    }
}

async fn try_items(app: &App, tenant: &str, handle: &str) -> anyhow::Result<Vec<Value>> {
    // Every session may use it already: nothing to choose.
    if crate::overflow::settings().all {
        return Ok(vec![]);
    }
    let sessions = crate::db::sessions(&app.db, tenant).await?;
    let chosen = crate::overflow::chosen(app, tenant).await?;
    let waiting = waiting(&sessions, &chosen);
    if waiting.values().flatten().all(|s| s["chosen"] == json!(true)) || !admin(app, tenant, handle).await {
        return Ok(vec![]);
    }
    let now = crate::db::now_ms();
    let fleets = pools(app, tenant, now).await?;
    let capped = crate::overflow_cap::capped(app, tenant).await?;
    let mut out = vec![];
    for (harness, list) in waiting {
        let pool = &fleets[&harness];
        let Some(o) = payer(pool, capped) else { continue };
        if list.iter().all(|s| s["chosen"] == json!(true)) {
            continue;
        }
        out.push(item(&harness, list, pool, o, now));
    }
    Ok(out)
}

fn item(harness: &str, list: Vec<Value>, pool: &Value, o: &Value, now: i64) -> Value {
    let room_at = pool["roomAt"].as_str().and_then(|t| t.parse::<jiff::Timestamp>().ok()).map(|t| t.as_millisecond());
    let asked = list.iter().filter_map(|s| s["at"].as_i64()).filter(|at| *at > 0).min().unwrap_or(now);
    let left = o["limit"].as_f64().zip(o["spent"].as_f64()).map(|(l, s)| ((l - s).max(0.0) * 100.0).round() / 100.0);
    let sessions: Vec<Value> = list
        .into_iter()
        .map(|mut s| {
            s.as_object_mut().map(|m| m.remove("at"));
            s
        })
        .collect();
    json!({
        "id": format!("limits:{harness}"),
        "kind": "limits",
        "title": headline(harness, sessions.len(), room_at, now),
        "where": "anywhere",
        "needs": [],
        "askedAt": asked,
        "ended": false,
        "done": null,
        "limits": {
            "harness": harness,
            "roomAt": pool["roomAt"],
            "account": o["email"],
            "currency": o["currency"],
            "perHour": o["perHour"].as_f64().or(o["avgPerHour"].as_f64()),
            "left": left,
            "limit": o["limit"],
            "sessions": sessions,
        },
    })
}

/// Tell the admins' phones once when the choice comes up for `harness`, and forget it once it's gone, so the next time
/// is told again. Run with each usage check (`usage::check_now`).
pub async fn events(app: &App, tenant: &str, harness: &str, pool: &Value, now: i64) -> anyhow::Result<()> {
    remember(tenant, harness, pool);
    let key = format!("{tenant}/{harness}/overflow-choose");
    let open = if crate::overflow::settings().all {
        None
    } else {
        let capped = crate::overflow_cap::capped(app, tenant).await?;
        match payer(pool, capped) {
            None => None,
            Some(_) => {
                let sessions = crate::db::sessions(&app.db, tenant).await?;
                let chosen = crate::overflow::chosen(app, tenant).await?;
                waiting(&sessions, &chosen)
                    .remove(harness)
                    .filter(|l| l.iter().any(|s| s["chosen"] != json!(true)))
                    .map(|l| l.len())
            }
        }
    };
    match open {
        Some(n) => {
            let new = sqlx::query("INSERT OR IGNORE INTO usage_alerts (tenant, since) VALUES (?, ?)")
                .bind(&key)
                .bind(now)
                .execute(&app.db)
                .await?
                .rows_affected()
                == 1;
            if new {
                let room_at =
                    pool["roomAt"].as_str().and_then(|t| t.parse::<jiff::Timestamp>().ok()).map(|t| t.as_millisecond());
                let summary = format!(
                    "{} Choose which keep working on {}'s extra usage.",
                    headline(harness, n, room_at, now),
                    pool["overflow"]["email"].as_str().unwrap_or("the overflow account")
                );
                crate::usage::publish(app, tenant, KIND, harness, now, summary, pool).await;
                // Needs you's readers wait on the fleet: the item that came with the account's room shows now.
                app.links.fleet_touched();
            }
        }
        None => {
            let gone = sqlx::query("DELETE FROM usage_alerts WHERE tenant = ?").bind(&key).execute(&app.db).await?;
            if gone.rows_affected() > 0 {
                app.links.fleet_touched();
            }
        }
    }
    Ok(())
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tick {
    node: String,
    session_id: String,
    on: bool,
}

const REFUSED: Speak = Speak::Refused("a page's chat doesn't choose who spends extra usage");

/// `POST /v1/todo/<id>/overflow` `{node, sessionId, on}`: tick (or untick) a waiting session for the overflow account.
/// A person only (a device, or the dashboard for its signed-in person), one of the admins, and only a session the item
/// lists.
pub async fn post_tick(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(t): Json<Tick>,
) -> ApiResult {
    crate::push::nudge_badges();
    let Some(harness) = id.strip_prefix("limits:").filter(|h| !h.is_empty() && h.len() <= 40) else {
        return Err((StatusCode::BAD_REQUEST, format!("{id:?} isn't a usage-limit item's ID")));
    };
    let (_, who, _) =
        crate::api::acting_person_by(&app, &headers, "chooses a session for extra usage", "todo/overflow", REFUSED)
            .await?;
    let handle = who.strip_prefix("person:").unwrap_or(&who).to_string();
    if !admin(&app, DEFAULT_TENANT, &handle).await {
        return Err((StatusCode::FORBIDDEN, "only the organisation's admins choose who spends extra usage".into()));
    }
    let items = try_items(&app, DEFAULT_TENANT, &handle).await.map_err(internal)?;
    let listed = items.iter().filter(|i| i["limits"]["harness"] == json!(harness)).any(|i| {
        i["limits"]["sessions"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|s| s["node"] == json!(t.node) && s["sessionId"] == json!(t.session_id))
    });
    if !listed {
        return Err((
            StatusCode::CONFLICT,
            "that session isn't waiting for usage any more, or the overflow account can't pay now".into(),
        ));
    }
    let db = |e: sqlx::Error| internal(e.into());
    if t.on {
        sqlx::query(
            "INSERT INTO session_overflow (tenant, node, session_id, set_by, at) VALUES (?, ?, ?, ?, ?)
             ON CONFLICT (tenant, node, session_id) DO UPDATE SET set_by = excluded.set_by, at = excluded.at",
        )
        .bind(DEFAULT_TENANT)
        .bind(&t.node)
        .bind(&t.session_id)
        .bind(&who)
        .bind(crate::db::now_ms())
        .execute(&app.db)
        .await
        .map_err(db)?;
    } else {
        sqlx::query("DELETE FROM session_overflow WHERE tenant = ? AND node = ? AND session_id = ?")
            .bind(DEFAULT_TENANT)
            .bind(&t.node)
            .bind(&t.session_id)
            .execute(&app.db)
            .await
            .map_err(db)?;
    }
    tracing::info!(node = %t.node, session = %t.session_id, by = %who, on = t.on, "overflow account for a session, from Needs you");
    crate::overflow::publish(&app, DEFAULT_TENANT, &t.node).await;
    if let Err(e) = crate::pausing::check(&app, DEFAULT_TENANT, crate::db::now_ms()).await {
        tracing::warn!("the usage pause check after an overflow choice failed: {e}");
    }
    app.links.fleet_touched();
    Ok(Json(json!({"ok": true})))
}

#[cfg(test)]
#[path = "overflow_choice_tests.rs"]
mod tests;
