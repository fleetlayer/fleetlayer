//! The overflow account's daily spending cap (sc-12809, `docs/usage.md`, "A daily cap"). The cap is an amount per
//! rolling 24 hours, in the account's currency, and it always applies. Once the last 24 hours' extra usage reaches it,
//! the overflow account closes to every session and the tenant's admins are asked whether to allow another cap's worth.
//! What they allow lasts until the episode ends: it opens again by itself once the last 24 hours' spending falls back under the cap, and any allowance goes
//! with that episode. An account that's in use but hasn't been read lately is closed too, since its spending can't be
//! seen.
//!
//! The cap is the tenant's row in `overflow_cap_limit` once anyone has set it, and `usage.overflow.daily_cap` from the
//! settings until then. A signed-in admin changes it on the dashboard (`POST /v1/usage/overflow-cap`); an agent with
//! `fleetlayer usage cap` lowers it at once, but raising it or turning it off is `spend` on `overflow-cap:<amount>`,
//! which asks the person ([`set_by_agent`]).
//!
//! One row per harness in `overflow_caps` while an episode lasts. Checked with the usage forecast
//! ([`crate::usage::check_now`]), when a question is decided, and when the cap changes.

use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};

use crate::App;
use crate::db::now_ms;
use fleetlayer_protocol::ext::Event;

/// The verb of the questions: carrying on, or raising the cap, is spending the person's money.
pub const VERB: &str = "spend";
/// Who asks to carry on past the cap: the control plane's own usage check.
pub const WHO: &str = "fleetlayer";
/// The target an agent's raise is decided on: `overflow-cap:<amount>`, or `overflow-cap:off`.
pub const LIMIT_TARGET: &str = "overflow-cap";

/// The largest cap anyone may set, in the account's currency: past it, a typo rather than a choice.
pub const MAX_AMOUNT: f64 = 1_000_000.0;

/// An account in use whose spending is older than this can't be seen, so it's closed until it's read again. The hub
/// polls each account every few minutes.
const UNREAD_AFTER_MS: i64 = 30 * 60_000;

/// The question's target for carrying on past a harness's cap.
pub fn target(harness: &str) -> String {
    format!("overflow:{harness}")
}

/// The target an agent's change to `amount` (None: no cap) is decided on, the amount in it, so a yes to one amount
/// never lets another through.
pub fn limit_target(amount: Option<f64>) -> String {
    match amount {
        Some(a) => format!("{LIMIT_TARGET}:{}", plain_amount(a)),
        None => format!("{LIMIT_TARGET}:off"),
    }
}

/// An amount as written in a target or a message: no trailing zeros (`250`, `12.5`).
pub fn plain_amount(a: f64) -> String {
    let s = format!("{a:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Whether `a` can be a cap: above zero, at most two decimal places, and no more than [`MAX_AMOUNT`].
pub fn valid_amount(a: f64) -> Result<(), String> {
    if !a.is_finite() || a <= 0.0 {
        return Err(format!("{a} isn't an amount above zero (leave the cap out, or turn it off, for none)"));
    }
    if a > MAX_AMOUNT {
        return Err(format!("{a} is more than {} a day", plain_amount(MAX_AMOUNT)));
    }
    if ((a * 100.0).round() - a * 100.0).abs() > 1e-6 {
        return Err(format!("{a} has more than two decimal places"));
    }
    Ok(())
}

/// The tenant's cap: the one set with Fleetlayer, else the settings' `daily_cap`. None: no cap.
pub async fn limit(app: &App, tenant: &str) -> anyhow::Result<Option<f64>> {
    let row: Option<Option<f64>> = sqlx::query_scalar("SELECT amount FROM overflow_cap_limit WHERE tenant = ?")
        .bind(tenant)
        .fetch_optional(&app.db)
        .await?;
    Ok(match row {
        Some(set) => set,
        None => crate::overflow::settings().daily_cap,
    })
}

/// Whether the overflow account is closed by its cap, or because its spending can't be read: no session may use it.
pub async fn capped(app: &App, tenant: &str) -> anyhow::Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM overflow_caps WHERE tenant = ? AND state IN ('capped', 'unread'))",
    )
    .bind(tenant)
    .fetch_one(&app.db)
    .await?)
}

/// How often the cap is checked without readings arriving: an account whose hub went quiet must still close.
const SWEEP_EVERY: std::time::Duration = std::time::Duration::from_secs(300);
/// When the last sweep finished without an error (ms), for `/healthz`: 0 before the first.
static LAST_SWEEP: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
/// When the sweeps started (ms): 0 until [`start`].
static SWEEPS_FROM: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

/// Start checking every tenant's overflow accounts every few minutes, readings or not (hosted audit, sc-12809):
/// [`check`] otherwise runs only when usage readings arrive, and an account whose hub stopped sending them would
/// never be seen unread.
pub fn start(app: std::sync::Arc<App>) {
    use std::sync::atomic::Ordering;
    if SWEEPS_FROM.compare_exchange(0, now_ms(), Ordering::SeqCst, Ordering::SeqCst).is_err() {
        return;
    }
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(SWEEP_EVERY).await;
            match sweep(&app, now_ms()).await {
                Ok(()) => LAST_SWEEP.store(now_ms(), Ordering::Relaxed),
                Err(e) => tracing::warn!("checking the overflow accounts' caps: {e:#}"),
            }
        }
    });
}

/// Check every tenant's overflow accounts against their caps at `now`.
pub async fn sweep(app: &App, now: i64) -> anyhow::Result<()> {
    let tenants: Vec<String> =
        sqlx::query_scalar("SELECT DISTINCT tenant FROM readings WHERE kind LIKE '%.overflow' ORDER BY tenant")
            .fetch_all(&app.db)
            .await?;
    for tenant in tenants {
        let t = Box::pin(crate::usage::current(app, &tenant, now)).await?;
        for (harness, pool) in t["fleets"].as_object().into_iter().flatten() {
            Box::pin(check(app, &tenant, harness, &pool["overflow"], now)).await;
        }
    }
    Ok(())
}

/// What `/healthz` reports degraded: the sweeps stopped, or keep failing.
pub fn problems() -> Vec<String> {
    use std::sync::atomic::Ordering;
    let from = SWEEPS_FROM.load(Ordering::Relaxed);
    if from == 0 {
        return vec![];
    }
    let last = LAST_SWEEP.load(Ordering::Relaxed).max(from);
    if now_ms() - last > 3 * SWEEP_EVERY.as_millis() as i64 {
        return vec![
            "the overflow account's daily cap isn't being checked: no sweep has finished in 15 minutes".to_string(),
        ];
    }
    vec![]
}

/// A machine's name as the plane would enrol it, for Fleetlayer's own words.
fn plain_node(n: &str) -> bool {
    !n.is_empty() && n.len() <= 64 && n.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Whether the cap has closed `harness`'s overflow account (capped, or not read lately).
pub async fn closed(app: &App, tenant: &str, harness: &str) -> anyhow::Result<bool> {
    Ok(episode(app, tenant, harness).await?.is_some_and(|r| r.0 == "capped" || r.0 == "unread"))
}

/// A harness's name as Fleetlayer would write it (`claude`, `codex`): a usage reading's kind names it, and any node can
/// send one, so anything else never goes into Fleetlayer's own words.
pub fn plain_harness(h: &str) -> bool {
    !h.is_empty() && h.len() <= 32 && h.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// A currency code (`USD`), else nothing: it comes from the usage reading too.
fn currency(overflow: &Value) -> &str {
    overflow["currency"].as_str().filter(|c| c.len() == 3 && c.bytes().all(|b| b.is_ascii_uppercase())).unwrap_or("")
}

fn money(amount: f64, currency: &str) -> String {
    format!("{amount:.2} {currency}").trim_end().to_string()
}

/// Check a harness's overflow account (`overflow`, its part of the usage trend) against the cap.
pub async fn check(app: &App, tenant: &str, harness: &str, overflow: &Value, now: i64) {
    let checked = match limit(app, tenant).await {
        Ok(cap) => try_check(app, tenant, harness, overflow, now, cap).await,
        Err(e) => Err(e),
    };
    if let Err(e) = checked {
        tracing::warn!(harness, "checking the overflow account's cap: {e:#}");
    }
}

/// The episode's row: its state, its open question and its allowance.
type Episode = (String, Option<String>, f64);

async fn episode(app: &App, tenant: &str, harness: &str) -> anyhow::Result<Option<Episode>> {
    Ok(sqlx::query_as("SELECT state, approval, allowance FROM overflow_caps WHERE tenant = ? AND harness = ?")
        .bind(tenant)
        .bind(harness)
        .fetch_optional(&app.db)
        .await?)
}

async fn forget(app: &App, tenant: &str, harness: &str) -> anyhow::Result<()> {
    sqlx::query("DELETE FROM overflow_caps WHERE tenant = ? AND harness = ?")
        .bind(tenant)
        .bind(harness)
        .execute(&app.db)
        .await?;
    Ok(())
}

/// [`check`] with the cap given.
async fn try_check(
    app: &App,
    tenant: &str,
    harness: &str,
    overflow: &Value,
    now: i64,
    cap: Option<f64>,
) -> anyhow::Result<()> {
    if !plain_harness(harness) {
        return Ok(());
    }
    let row = episode(app, tenant, harness).await?;
    let Some(cap) = cap else {
        return end(app, tenant, harness, row, overflow).await;
    };
    let in_use = overflow["inUse"] == true;
    let read_at = overflow["readAt"].as_str().and_then(|s| s.parse::<jiff::Timestamp>().ok());
    // More than one machine says it's the hub: neither's figures can be trusted, whether or not either says it's in use.
    let hubs: Vec<&str> = overflow["hubs"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    if hubs.len() > 1 {
        return unread(app, tenant, harness, row, (overflow, Some(&hubs)), now).await;
    }
    if in_use && read_at.is_none_or(|t| now - t.as_millisecond() > UNREAD_AFTER_MS) {
        return unread(app, tenant, harness, row, (overflow, None), now).await;
    }
    let spent = overflow["spentDay"].as_f64().unwrap_or(0.0);
    let currency = currency(overflow);
    match row {
        // Read again: as if no episode had started.
        Some((state, _, _)) if state == "unread" => {
            forget(app, tenant, harness).await?;
            if in_use && spent >= cap {
                close(app, tenant, harness, overflow, now, (spent, cap, 0.0)).await?;
            } else {
                tell_nodes(app, tenant).await;
                let summary = format!(
                    "The {harness} overflow account's spending is read again, so it's open to the sessions you chose."
                );
                publish(app, tenant, "usage.overflow_uncapped", harness, summary, overflow).await;
            }
        }
        None => {
            if in_use && spent >= cap {
                close(app, tenant, harness, overflow, now, (spent, cap, 0.0)).await?;
            }
        }
        Some((state, approval, allowance)) if state == "capped" => {
            let approved = match &approval {
                Some(id) => status(app, tenant, id).await?.as_deref() == Some("approved"),
                None => false,
            };
            if approved {
                let allowance = allowance + cap;
                set_state(app, tenant, harness, "carry_on", allowance).await?;
                tell_nodes(app, tenant).await;
                let summary = format!(
                    "You allowed another {}: the {harness} overflow account is open again to the sessions you chose, \
                     until it has spent {} in 24 hours.",
                    money(cap, currency),
                    money(cap + allowance, currency)
                );
                publish(app, tenant, "usage.overflow_carry_on", harness, summary, overflow).await;
            } else if spent < cap + allowance {
                // Under the cap again (time passed, or the cap went up): open, and the question goes.
                if let Some(id) = &approval {
                    withdraw(app, tenant, id, "fleetlayer (back under the cap)").await;
                }
                if allowance > 0.0 && spent >= cap {
                    set_state(app, tenant, harness, "carry_on", allowance).await?;
                } else {
                    forget(app, tenant, harness).await?;
                }
                tell_nodes(app, tenant).await;
                let summary = format!(
                    "The {harness} overflow account's last 24 hours are under its cap again, so it's open to the \
                     sessions you chose."
                );
                publish(app, tenant, "usage.overflow_uncapped", harness, summary, overflow).await;
            }
            // Refused or not answered yet: it stays closed until the spending falls under the cap.
        }
        Some((_, _, allowance)) => {
            // Carrying on: back under the cap ends the episode and its allowance; past cap and allowance closes it
            // again, with a new question.
            if spent < cap {
                forget(app, tenant, harness).await?;
            } else if in_use && spent >= cap + allowance {
                close(app, tenant, harness, overflow, now, (spent, cap, allowance)).await?;
            }
        }
    }
    Ok(())
}

/// The account is in use but its spending hasn't been read lately: closed until it is, any question withdrawn.
async fn unread(
    app: &App,
    tenant: &str,
    harness: &str,
    row: Option<Episode>,
    (overflow, hubs): (&Value, Option<&[&str]>),
    now: i64,
) -> anyhow::Result<()> {
    if row.as_ref().is_some_and(|r| r.0 == "unread") {
        return Ok(());
    }
    if let Some((_, Some(approval), _)) = &row {
        withdraw(app, tenant, approval, "fleetlayer (its spending can't be read)").await;
    }
    sqlx::query(
        "INSERT INTO overflow_caps (tenant, harness, state, approval, allowance, since) VALUES (?, ?, 'unread', NULL, 0, ?)
         ON CONFLICT (tenant, harness) DO UPDATE SET state = 'unread', approval = NULL, allowance = 0",
    )
    .bind(tenant)
    .bind(harness)
    .bind(now)
    .execute(&app.db)
    .await?;
    tell_nodes(app, tenant).await;
    let summary = match hubs {
        // Machine names are the plane's own (enrolment), but only plain ones go into Fleetlayer's words.
        Some(hubs) => {
            let named: Vec<&str> = hubs.iter().copied().filter(|n| plain_node(n)).collect();
            format!(
                "{} machines sent which account is the {harness} overflow account in the last 24 hours ({}), so \
                 Fleetlayer can't tell whose figures to count: the overflow account is closed to every session until only one \
                 has for 24 hours. Only the machine that runs the AI auth hub should.",
                hubs.len(),
                named.join(", ")
            )
        }
        None => format!(
            "The {harness} overflow account's spending hasn't been read for over 30 minutes while it's in use, so \
             it's closed to every session until it is. Check the machine that holds its sign-in."
        ),
    };
    publish(app, tenant, "usage.overflow_unread", harness, summary, overflow).await;
    Ok(())
}

/// Close the overflow account past its cap and ask the admins: (spent in 24 hours, the cap, the allowance already
/// allowed so far in this episode).
async fn close(
    app: &App,
    tenant: &str,
    harness: &str,
    overflow: &Value,
    now: i64,
    (spent, cap, allowance): (f64, f64, f64),
) -> anyhow::Result<()> {
    let currency = currency(overflow);
    let id = format!("ap_{}", crate::db::new_id());
    sqlx::query(
        "INSERT INTO overflow_caps (tenant, harness, state, approval, allowance, since) VALUES (?, ?, 'capped', ?, ?, ?)
         ON CONFLICT (tenant, harness) DO UPDATE SET state = 'capped', approval = excluded.approval",
    )
    .bind(tenant)
    .bind(harness)
    .bind(&id)
    .bind(allowance)
    .bind(now)
    .execute(&app.db)
    .await?;
    let over = if allowance > 0.0 {
        format!("your daily cap of {} and the {} more you allowed", money(cap, currency), money(allowance, currency))
    } else {
        format!("your daily cap of {}", money(cap, currency))
    };
    let month = overflow["spent"].as_f64().map(|s| format!(" It has spent {} this month.", money(s, currency)));
    let detail = format!(
        "The {harness} overflow account spent {} in the last 24 hours, reaching {over}, so no session may use it now.{} \
         Approve to let the sessions you chose spend another {}, until the last 24 hours' spending falls under the cap \
         again. Deny, or leave it, to keep them waiting: it opens again by itself once it does.",
        money(spent, currency),
        month.unwrap_or_default(),
        money(cap, currency)
    );
    crate::approvals::file_own(app, tenant, &id, WHO, VERB, &target(harness), &detail).await?;
    tell_nodes(app, tenant).await;
    let summary = format!(
        "The {harness} overflow account spent {} in the last 24 hours, reaching {over}: it's closed to every session \
         until you allow more, raise the cap, or the spending falls under it.",
        money(spent, currency)
    );
    publish(app, tenant, "usage.overflow_capped", harness, summary, overflow).await;
    Ok(())
}

/// End an episode: the cap was turned off.
async fn end(app: &App, tenant: &str, harness: &str, row: Option<Episode>, overflow: &Value) -> anyhow::Result<()> {
    let Some((state, approval, _)) = row else { return Ok(()) };
    forget(app, tenant, harness).await?;
    if let Some(id) = &approval {
        withdraw(app, tenant, id, "fleetlayer (the cap was turned off)").await;
    }
    if state != "carry_on" {
        tell_nodes(app, tenant).await;
        let summary = format!(
            "The cap is turned off, so the {harness} overflow account is open again to the sessions you chose."
        );
        publish(app, tenant, "usage.overflow_uncapped", harness, summary, overflow).await;
    }
    Ok(())
}

async fn set_state(app: &App, tenant: &str, harness: &str, state: &str, allowance: f64) -> anyhow::Result<()> {
    sqlx::query("UPDATE overflow_caps SET state = ?, allowance = ? WHERE tenant = ? AND harness = ?")
        .bind(state)
        .bind(allowance)
        .bind(tenant)
        .bind(harness)
        .execute(&app.db)
        .await?;
    Ok(())
}

async fn status(app: &App, tenant: &str, id: &str) -> anyhow::Result<Option<String>> {
    Ok(sqlx::query_scalar("SELECT status FROM approvals WHERE tenant = ? AND id = ?")
        .bind(tenant)
        .bind(id)
        .fetch_optional(&app.db)
        .await?)
}

/// Withdraw a question nobody needs to answer now, if it's still open.
async fn withdraw(app: &App, tenant: &str, id: &str, by: &str) {
    if let Ok(Some(s)) = status(app, tenant, id).await
        && s == "pending"
        && let Err(e) = crate::approvals::decide(&app.db, tenant, id, false, None, by).await
    {
        tracing::warn!("withdrawing the overflow cap's question: {e:#}");
    }
}

/// Check every harness's overflow account now: a question was decided, or the cap changed.
pub async fn decided(app: &App, tenant: &str) {
    let now = now_ms();
    let trend = match crate::usage::current(app, tenant, now).await {
        Ok(t) => t,
        Err(e) => return tracing::warn!("reading usage for the overflow cap: {e:#}"),
    };
    for (harness, pool) in trend["fleets"].as_object().into_iter().flatten() {
        check(app, tenant, harness, &pool["overflow"], now).await;
    }
}

/// What `fleetlayer usage cap` and the dashboard show: the cap and each harness's last 24 hours.
pub async fn shown(app: &App, tenant: &str) -> anyhow::Result<Value> {
    let cap = limit(app, tenant).await?;
    let set: Option<(String, i64)> = sqlx::query_as("SELECT set_by, set_at FROM overflow_cap_limit WHERE tenant = ?")
        .bind(tenant)
        .fetch_optional(&app.db)
        .await?;
    let trend = crate::usage::current(app, tenant, now_ms()).await?;
    let mut accounts = vec![];
    for (harness, pool) in trend["fleets"].as_object().into_iter().flatten() {
        let o = &pool["overflow"];
        if o.is_null() || !plain_harness(harness) {
            continue;
        }
        let row = episode(app, tenant, harness).await?;
        accounts.push(json!({
            "harness": harness,
            "email": o["email"],
            "spentDay": o["spentDay"],
            "currency": currency(o),
            "inUse": o["inUse"],
            "state": row.as_ref().map(|r| r.0.clone()),
            "allowance": row.as_ref().map(|r| r.2),
            "approval": row.as_ref().and_then(|r| r.1.clone()),
        }));
    }
    Ok(json!({
        "cap": cap,
        "from": if set.is_some() { "set" } else { "settings" },
        "setBy": set.as_ref().map(|s| s.0.clone()),
        "setAt": set.as_ref().map(|s| jiff::Timestamp::from_millisecond(s.1).map(|t| t.to_string()).unwrap_or_default()),
        "accounts": accounts,
    }))
}

/// Set the tenant's cap to `amount` (None: no cap), as `by`, audited, with a notice to the admins and the accounts
/// checked again at once. The caller has decided that `by` may.
pub async fn set_limit(app: &App, tenant: &str, amount: Option<f64>, by: &str) -> anyhow::Result<Option<f64>> {
    if let Some(a) = amount {
        valid_amount(a).map_err(anyhow::Error::msg)?;
    }
    let before = limit(app, tenant).await?;
    let entry = crate::audit::Entry {
        decision: "changed".into(),
        subject: by.into(),
        verb: VERB.into(),
        target: limit_target(amount),
        reason: format!("the overflow account's daily cap, {} before", before.map_or("none".into(), plain_amount)),
    };
    // Written before the change: nothing changes that the log doesn't show.
    app.audit.record(&app.db, tenant, entry).await?;
    sqlx::query(
        "INSERT INTO overflow_cap_limit (tenant, amount, set_by, set_at) VALUES (?, ?, ?, ?)
         ON CONFLICT (tenant) DO UPDATE SET amount = excluded.amount, set_by = excluded.set_by, set_at = excluded.set_at",
    )
    .bind(tenant)
    .bind(amount)
    .bind(by)
    .bind(now_ms())
    .execute(&app.db)
    .await?;
    let shown = |a: Option<f64>| a.map_or("no cap".to_string(), |a| format!("{} a day", plain_amount(a)));
    let summary = format!("{by} changed the overflow account's cap from {} to {}.", shown(before), shown(amount));
    let e = Event {
        channel: crate::usage::CHANNEL.into(),
        kind: "usage.overflow_cap_set".into(),
        subject: None,
        at: jiff::Timestamp::now(),
        dedupe_key: Some(format!("usage.overflow_cap_set:{}", now_ms())),
        summary,
        body: json!({"before": before, "after": amount, "by": by}),
    };
    let _ = crate::route::publish(app, tenant, e, "fleetlayer usage cap").await;
    decided(app, tenant).await;
    Ok(before)
}

/// `link/overflow_cap` from `from_node`: an agent reads the cap, or changes it. Only a session of a node, and never an
/// untrusted one, may change it. Lowering it applies at once; raising it, or turning it off, is `spend` on
/// [`limit_target`] with the agent's why, which asks the person unless a rule of theirs names that very target.
pub async fn set_by_agent(app: &App, tenant: &str, from_node: &str, r: l::OverflowCap) -> Result<Value, RpcError> {
    let internal = RpcError::internal;
    let amount = match (r.amount, r.off) {
        (None, false) => return shown(app, tenant).await.map_err(internal),
        (Some(_), true) => return Err(RpcError::invalid_params("give an amount or off, not both")),
        (Some(a), false) => {
            valid_amount(a).map_err(RpcError::invalid_params)?;
            Some(a)
        }
        (None, true) => None,
    };
    let plain = !r.caller.is_empty() && r.caller != "-" && !r.caller.contains([':', '@']);
    if !plain {
        return Err(RpcError::refused("only an agent session changes the overflow account's cap"));
    }
    let caller = format!("{}@{from_node}", r.caller);
    if crate::authz::untrusted(app, tenant, &caller).await {
        return Err(RpcError::refused("an untrusted agent can't change the overflow account's cap"));
    }
    let before = limit(app, tenant).await.map_err(internal)?;
    let raise = match (before, amount) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(b), Some(a)) => a > b,
    };
    if raise {
        crate::authz::check_why(app, tenant, &caller, VERB, &limit_target(amount), r.justification.as_deref()).await?;
    }
    set_limit(app, tenant, amount, &caller).await.map_err(internal)?;
    shown(app, tenant).await.map_err(internal)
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
