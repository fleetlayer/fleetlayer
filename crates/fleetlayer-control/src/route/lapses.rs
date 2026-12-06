//! A subscription that stops being allowed is said, never dropped silently (sc-10305). An agent's own subscription is
//! decided again at each event (sc-9905): when the rules change under it (a second person joins, an `owners:` line
//! gives the channel to someone else, a rule goes), its events stop. The first event it misses records that, and
//! publishes `access.subscription_stopped` on `access`: delivered to the agent itself, and seen by the admins (who can
//! give the channel an owner or allow it with a rule) and by the agent's owner. When it's allowed again, one
//! `access.subscription_resumed` says so.

use fleetlayer_protocol::ext::Event;

use crate::App;
use crate::db::now_ms;

pub const STOPPED: &str = "access.subscription_stopped";
pub const RESUMED: &str = "access.subscription_resumed";

/// Record what changed for the agents subscribed to `channel` under their own grant: `held` may still have its events,
/// `lapsed` (each agent, and the name its session goes by now) may not. Says each change once.
pub async fn note(app: &App, tenant: &str, channel: &str, held: &[&String], lapsed: &[(&String, &String)]) {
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
    for (target, to) in lapsed {
        if recorded.contains(target) {
            continue;
        }
        let new =
            sqlx::query("INSERT OR IGNORE INTO subscription_lapses (tenant, target, channel, at) VALUES (?, ?, ?, ?)")
                .bind(tenant)
                .bind(target.as_str())
                .bind(channel)
                .bind(now_ms())
                .execute(&app.db)
                .await;
        if matches!(new, Ok(r) if r.rows_affected() == 1) {
            say(app, tenant, STOPPED, target, channel, Some(to)).await;
        }
    }
    for target in held.iter().filter(|t| recorded.contains(t)) {
        let gone = sqlx::query("DELETE FROM subscription_lapses WHERE tenant = ? AND channel = ? AND target = ?")
            .bind(tenant)
            .bind(channel)
            .bind(target.as_str())
            .execute(&app.db)
            .await;
        if matches!(gone, Ok(r) if r.rows_affected() == 1) {
            say(app, tenant, RESUMED, target, channel, None).await;
        }
    }
}

/// The event for one change, published on `access`, and for a stop also delivered to the agent (`to`), which no
/// longer hears the channel and may not hear `access` either.
async fn say(app: &App, tenant: &str, kind: &str, target: &str, channel: &str, to: Option<&String>) {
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
    // Publishing re-enters delivery, which may note changes on `access` in turn: boxed, and each change is said once.
    let id = match Box::pin(super::publish_matching(app, tenant, e.clone(), "fleetlayer access control", &[])).await {
        Ok((id, _)) => id,
        Err(e) => return tracing::warn!("recording a stopped subscription: {}", e.message),
    };
    if let (Some(id), Some(to)) = (id, to) {
        let r = Box::pin(super::deliver_event(app, tenant, id, &e, "fleetlayer access control", to.clone())).await;
        if !r.ok {
            tracing::info!(to = to.as_str(), "telling an agent its subscription stopped: {:?}", r.error);
        }
    }
}
