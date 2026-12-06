//! A subscription that stops being allowed is said, never dropped silently (sc-10305). An agent's own subscription is
//! decided again at each event (sc-9905): when the rules change under it (a second person joins, an `owners:` line
//! gives the channel to someone else, a rule goes), its events stop. After the first event it misses goes out, that's
//! recorded and `access.subscription_stopped` is published on `access` and delivered to the agent itself; once it's
//! allowed again, `access.subscription_resumed` the same way. Who else sees them is `private_events` (agents) and
//! `api::Reader::show` (people): the agent's owner, and the admins when the agent's machine is nobody's or the
//! tenant's, as with refusals. A watch rests on the same grant but ends when it fires: it isn't said.

use std::collections::HashSet;

use fleetlayer_protocol::ext::Event;

use super::Granted;
use crate::App;
use crate::db::now_ms;

pub const STOPPED: &str = "access.subscription_stopped";
pub const RESUMED: &str = "access.subscription_resumed";

const SOURCE: &str = "fleetlayer access control";

/// Record what changed for the agents subscribed to `channel` under their own grant, and say each change once.
pub(super) async fn note(app: &App, tenant: &str, channel: &str, g: Granted) {
    let key = (tenant.to_string(), channel.to_string());
    let Some(known) = channels(app).await else { return };
    // Nothing stopped here before, and nothing now: the usual case costs no query.
    if g.lapsed.is_empty() && !known.contains(&key) {
        return;
    }
    // A grant that couldn't be decided (the policy or the fleet didn't load) isn't a stop.
    if app.authz.fleet(&app.db).await.is_err() || app.authz.policy(&app.db, tenant).await.is_err() {
        return;
    }
    // Rows whose subscription is gone (unsubscribed, expired, handed over) go quietly.
    let _ = sqlx::query(
        "DELETE FROM subscription_lapses WHERE tenant = ?1 AND channel = ?2
         AND target NOT IN (SELECT target FROM subscriptions WHERE tenant = ?1 AND channel = ?2)",
    )
    .bind(tenant)
    .bind(channel)
    .execute(&app.db)
    .await;
    let recorded: Vec<String> =
        match sqlx::query_scalar("SELECT target FROM subscription_lapses WHERE tenant = ? AND channel = ?")
            .bind(tenant)
            .bind(channel)
            .fetch_all(&app.db)
            .await
        {
            Ok(r) => r,
            Err(e) => return tracing::warn!("reading stopped subscriptions: {e}"),
        };
    let mut says = vec![];
    for (target, to) in g.lapsed.iter().filter(|(t, _)| !recorded.contains(t)) {
        let new =
            sqlx::query("INSERT OR IGNORE INTO subscription_lapses (tenant, target, channel, at) VALUES (?, ?, ?, ?)")
                .bind(tenant)
                .bind(target)
                .bind(channel)
                .bind(now_ms())
                .execute(&app.db)
                .await;
        if matches!(new, Ok(r) if r.rows_affected() == 1) {
            says.push((STOPPED, target.clone(), to.clone()));
        }
    }
    for target in g.held.iter().filter(|t| recorded.contains(t)) {
        let gone = sqlx::query("DELETE FROM subscription_lapses WHERE tenant = ? AND channel = ? AND target = ?")
            .bind(tenant)
            .bind(channel)
            .bind(target)
            .execute(&app.db)
            .await;
        if matches!(gone, Ok(r) if r.rows_affected() == 1) {
            says.push((RESUMED, target.clone(), target.clone()));
        }
    }
    let left = g.lapsed.iter().any(|(t, _)| !g.held.contains(t)) || recorded.iter().any(|t| !g.held.contains(t));
    if let Ok(mut c) = app.links.lapsed_channels.lock()
        && let Some(set) = c.as_mut()
    {
        if left {
            set.insert(key);
        } else {
            set.remove(&key);
        }
    }
    // Said at once: each publishes and delivers, and none waits on another.
    futures::future::join_all(says.iter().map(|(kind, target, to)| say(app, tenant, kind, target, channel, to))).await;
}

/// The channels with a stopped subscription, read from the database the first time.
async fn channels(app: &App) -> Option<HashSet<(String, String)>> {
    if let Ok(c) = app.links.lapsed_channels.lock()
        && let Some(set) = c.as_ref()
    {
        return Some(set.clone());
    }
    let rows: Vec<(String, String)> = sqlx::query_as("SELECT DISTINCT tenant, channel FROM subscription_lapses")
        .fetch_all(&app.db)
        .await
        .map_err(|e| tracing::warn!("reading stopped subscriptions: {e}"))
        .ok()?;
    let set: HashSet<(String, String)> = rows.into_iter().collect();
    if let Ok(mut c) = app.links.lapsed_channels.lock() {
        *c = Some(set.clone());
    }
    Some(set)
}

/// The event for one change: published on `access`, and delivered to the agent (`to`, the name its session goes by
/// now) unless its own subscription to `access` already brought it.
async fn say(app: &App, tenant: &str, kind: &str, target: &str, channel: &str, to: &str) {
    let summary = if kind == STOPPED {
        format!(
            "{target}'s subscription to {channel} stopped: access control no longer lets it subscribe. An admin can give \
             the channel an owner (owners:) or allow it with a rule; it resumes by itself once allowed."
        )
    } else {
        format!("{target}'s subscription to {channel} applies again")
    };
    let e = Event {
        channel: "access".into(),
        kind: kind.into(),
        subject: Some(target.to_string()),
        at: jiff::Timestamp::now(),
        dedupe_key: None,
        summary,
        body: serde_json::json!({"from": target, "channel": channel}),
    };
    tracing::info!(target, channel, kind, "subscription changed");
    // Publishing re-enters delivery and may note changes on `access` in turn: boxed, and each change is said once.
    let (id, heard) = match Box::pin(super::publish_matching(app, tenant, e.clone(), SOURCE, &[])).await {
        Ok((Some(id), r)) => (id, r.deliveries.iter().any(|d| d.ok && d.target == to)),
        Ok((None, _)) => return,
        Err(e) => return tracing::warn!("saying a subscription changed: {}", e.message),
    };
    if !heard {
        let r = Box::pin(super::deliver_event(app, tenant, id, &e, SOURCE, to.to_string())).await;
        if !r.ok {
            tracing::info!(to, "telling an agent its subscription changed: {:?}", r.error);
        }
    }
}

#[cfg(test)]
#[path = "lapses_tests.rs"]
mod tests;
