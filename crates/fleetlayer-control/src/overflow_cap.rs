//! The overflow account's spending cap while the person is away (sc-12809, `docs/usage.md`, "A cap while you're
//! away"). With `usage.overflow.away_cap` set, and nobody at their desk (no admin's presence reads `desk`: away,
//! asleep, or no fresh reading), spending faster than the cap closes the overflow account to every session. The
//! control plane then asks the admins whether to carry on: approving opens it again until someone's back at their
//! desk; refusing, or no answer, keeps it closed until then. Back at the desk, the cap lets go and the question is
//! withdrawn, since the person can see what's spending.
//!
//! One row per harness in `overflow_caps` while an episode lasts. Checked with the usage forecast
//! ([`crate::usage::check_now`]), and at once when the question is decided.

use serde_json::{Value, json};

use crate::App;
use crate::db::now_ms;
use fleetlayer_protocol::ext::Event;

/// The verb of the question: carrying on is spending the person's money.
pub const VERB: &str = "spend";
/// Who asks: the control plane's own usage check.
pub const WHO: &str = "fleetlayer";

/// The question's target for a harness's overflow account.
pub fn target(harness: &str) -> String {
    format!("overflow:{harness}")
}

/// Whether the overflow account is closed by its cap: no session may use it.
pub async fn capped(app: &App, tenant: &str) -> anyhow::Result<bool> {
    Ok(sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM overflow_caps WHERE tenant = ? AND state = 'capped')")
        .bind(tenant)
        .fetch_one(&app.db)
        .await?)
}

/// Whether one of the tenant's admins is at their desk, by the presence authority's reading.
async fn someone_at_desk(app: &App, tenant: &str, now: i64) -> anyhow::Result<bool> {
    let handles: Vec<String> = sqlx::query_scalar(
        "SELECT handle FROM members WHERE tenant = ? AND role = 'admin' AND removed_at IS NULL ORDER BY handle",
    )
    .bind(tenant)
    .fetch_all(&app.db)
    .await?;
    for h in handles {
        if crate::todo::presence(app, &h, now).await == "desk" {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Check a harness's overflow account (`overflow`, its part of the usage trend) against the cap.
pub async fn check(app: &App, tenant: &str, harness: &str, overflow: &Value, now: i64) {
    let cap = crate::overflow::settings().away_cap;
    if let Err(e) = try_check(app, tenant, harness, overflow, now, cap).await {
        tracing::warn!(harness, "checking the overflow account's cap: {e:#}");
    }
}

/// The spending rate the cap goes by: the faster of the last half hour's and the last two hours'.
fn rate(overflow: &Value) -> Option<f64> {
    [overflow["recentPerHour"].as_f64(), overflow["perHour"].as_f64()].into_iter().flatten().reduce(f64::max)
}

fn money(amount: f64, currency: &str) -> String {
    format!("{amount:.2} {currency}").trim_end().to_string()
}

/// [`check`] with the cap (`usage.overflow.away_cap`) given.
async fn try_check(
    app: &App,
    tenant: &str,
    harness: &str,
    overflow: &Value,
    now: i64,
    cap: Option<f64>,
) -> anyhow::Result<()> {
    let row: Option<(String, String)> =
        sqlx::query_as("SELECT state, approval FROM overflow_caps WHERE tenant = ? AND harness = ?")
            .bind(tenant)
            .bind(harness)
            .fetch_optional(&app.db)
            .await?;
    if someone_at_desk(app, tenant, now).await? {
        let Some((state, approval)) = row else { return Ok(()) };
        sqlx::query("DELETE FROM overflow_caps WHERE tenant = ? AND harness = ?")
            .bind(tenant)
            .bind(harness)
            .execute(&app.db)
            .await?;
        if state == "capped" {
            crate::approvals::decide(&app.db, tenant, &approval, false, None, "fleetlayer (back at the desk)").await?;
            tell_nodes(app, tenant).await;
            let summary = format!(
                "You're back at your desk, so the {harness} overflow account is open again to the \
                 sessions you chose."
            );
            publish(app, tenant, "usage.overflow_uncapped", harness, summary, overflow).await;
        }
        return Ok(());
    }
    match row {
        Some((state, approval)) if state == "capped" => {
            let status: Option<String> = sqlx::query_scalar("SELECT status FROM approvals WHERE tenant = ? AND id = ?")
                .bind(tenant)
                .bind(&approval)
                .fetch_optional(&app.db)
                .await?;
            if status.as_deref() == Some("approved") {
                sqlx::query("UPDATE overflow_caps SET state = 'carry_on' WHERE tenant = ? AND harness = ?")
                    .bind(tenant)
                    .bind(harness)
                    .execute(&app.db)
                    .await?;
                tell_nodes(app, tenant).await;
                let summary = format!(
                    "You said carry on: the {harness} overflow account is open again to the sessions you chose, with no \
                     cap until you're back at your desk."
                );
                publish(app, tenant, "usage.overflow_carry_on", harness, summary, overflow).await;
            }
            // Refused or not answered yet: it stays closed until they're back.
        }
        // They said carry on: no new cap until they're back.
        Some(_) => {}
        None => {
            let Some(cap) = cap else { return Ok(()) };
            let Some(rate) = rate(overflow).filter(|r| *r > cap) else { return Ok(()) };
            if overflow["inUse"] != true {
                return Ok(());
            }
            let currency = overflow["currency"].as_str().unwrap_or_default();
            let id = format!("ap_{}", crate::db::new_id());
            sqlx::query(
                "INSERT OR IGNORE INTO overflow_caps (tenant, harness, state, approval, since)
                 VALUES (?, ?, 'capped', ?, ?)",
            )
            .bind(tenant)
            .bind(harness)
            .bind(&id)
            .bind(now)
            .execute(&app.db)
            .await?;
            let spent = overflow["spent"].as_f64().map(|s| format!(" It has spent {} this month.", money(s, currency)));
            let detail = format!(
                "The {harness} overflow account was spending about {} an hour while you're away, over your cap of {} \
                 an hour (usage.overflow.away_cap), so no session may use it now.{} Approve to let the sessions you \
                 chose carry on until you're back at your desk. Deny, or leave it, to keep them waiting.",
                money(rate, currency),
                money(cap, currency),
                spent.unwrap_or_default()
            );
            crate::approvals::file_own(app, tenant, &id, WHO, VERB, &target(harness), &detail).await?;
            tell_nodes(app, tenant).await;
            let summary = format!(
                "The {harness} overflow account spent about {} an hour while you're away, over your cap of {}: it's \
                 closed to every session until you say carry on, or you're back at your desk.",
                money(rate, currency),
                money(cap, currency)
            );
            publish(app, tenant, "usage.overflow_capped", harness, summary, overflow).await;
        }
    }
    Ok(())
}

/// The cap's question was just decided: act on it now, not at the next usage check.
pub async fn decided(app: &App, tenant: &str) {
    let now = now_ms();
    let trend = match crate::usage::current(app, tenant, now).await {
        Ok(t) => t,
        Err(e) => return tracing::warn!("reading usage for a decided overflow cap: {e:#}"),
    };
    for (harness, pool) in trend["fleets"].as_object().into_iter().flatten() {
        check(app, tenant, harness, &pool["overflow"], now).await;
    }
}

/// Tell every node again which of its sessions may use the overflow account, now that the cap closed or opened it.
async fn tell_nodes(app: &App, tenant: &str) {
    let nodes: Vec<String> = sqlx::query_scalar("SELECT name FROM nodes WHERE tenant = ? ORDER BY name")
        .bind(tenant)
        .fetch_all(&app.db)
        .await
        .unwrap_or_default();
    for node in nodes {
        crate::overflow::publish(app, tenant, &node).await;
    }
}

async fn publish(app: &App, tenant: &str, kind: &str, harness: &str, summary: String, overflow: &Value) {
    let e = Event {
        channel: crate::usage::CHANNEL.into(),
        kind: kind.into(),
        subject: Some(harness.into()),
        at: jiff::Timestamp::now(),
        dedupe_key: Some(format!("{kind}:{harness}:{}", now_ms())),
        summary,
        body: json!({"harness": harness, "overflow": overflow}),
    };
    let _ = crate::route::publish(app, tenant, e, "fleetlayer usage check").await;
}

#[cfg(test)]
#[path = "overflow_cap_tests.rs"]
mod tests;
