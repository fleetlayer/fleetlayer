//! Usage-aware pausing (`docs/usage.md`, "Pausing"). Sessions marked with a tier (1 pauses first) pause when the share
//! of the week left across their harness's accounts drops below the tier's threshold (tier 1 also when the day's rate
//! runs the pool dry before a reset), and carry on once it's back above the threshold and a margin, which normally
//! means a reset. Unmarked sessions never pause.
//!
//! Pausing tells the session (the control plane's own notice, which reaches it even when it waits on its person),
//! marks it paused, and has its node hold every message and event to it (`link/usage_paused`; the node keeps them,
//! since sends on one node never come through here). A session still working after `interrupt_after` has its turn
//! interrupted. Carrying on tells it, then its node hands it what was held.
//!
//! The same check parks a session on the overflow account that isn't open to it, once that account spends extra usage
//! and the rotator can't move the session (`overflow_park.rs`, sc-13039), and carries it on when that ends.
//!
//! A loop runs the check every minute and records when it last ran: `problems` reports a check that stopped while
//! sessions are paused, or while an overflow account is in use, since nothing would park a session on it.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use fleetlayer_protocol::ext::{DeliveryKind, Event, From};
use fleetlayer_protocol::link::{self as l, DeliverRequest, PausedSession};
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};
use sqlx::Row;

use crate::App;
use crate::db::now_ms;

const MIN: i64 = 60_000;
/// How often the check runs.
const EVERY: Duration = Duration::from_secs(60);
/// A check older than this, with sessions paused, is a problem.
const STALE: i64 = 15 * MIN;
const CHANNEL: &str = crate::usage::CHANNEL;

/// `usage.pause` in the control plane's settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Pausing {
    /// The share of the week left (percent) below which each tier pauses, for every harness.
    pub tiers: BTreeMap<u8, f64>,
    /// Per harness, in place of `tiers`.
    pub harnesses: BTreeMap<String, BTreeMap<u8, f64>>,
    /// Tiers that also pause when the day's rate runs the pool dry before a reset.
    pub forecast: Vec<u8>,
    /// Points above its threshold the share must be back at before a tier carries on.
    pub resume_margin: f64,
    /// How long a paused session that's still working gets before its turn is interrupted; None never.
    pub interrupt_after: Option<i64>,
    /// Switch instead of pausing: these tiers are asked to move to another harness that has room (it spends that
    /// provider's allowance, so off by default).
    pub switch: Option<Switch>,
}

/// `usage.pause.switch`.
#[derive(Debug, Clone, PartialEq)]
pub struct Switch {
    /// The harness to switch to (`codex`).
    pub to: String,
    pub tiers: Vec<u8>,
}

/// How long a session asked to switch has before it's paused instead.
const SWITCH_WITHIN: i64 = 10 * MIN;

impl Default for Pausing {
    fn default() -> Pausing {
        Pausing {
            tiers: BTreeMap::from([(1, 30.0), (2, 15.0), (3, 5.0)]),
            harnesses: BTreeMap::new(),
            forecast: vec![1],
            resume_margin: 5.0,
            interrupt_after: Some(10 * MIN),
            switch: None,
        }
    }
}

impl Pausing {
    fn threshold(&self, harness: &str, tier: u8) -> Option<f64> {
        self.harnesses.get(harness).unwrap_or(&self.tiers).get(&tier).copied()
    }
}

static SETTINGS: OnceLock<Pausing> = OnceLock::new();

pub fn configure(p: Pausing) {
    let _ = SETTINGS.set(p);
}

fn settings() -> &'static Pausing {
    SETTINGS.get_or_init(Pausing::default)
}

/// A pool's state, from the trend: the share of the week left, whether the day's rate runs it dry before a reset, its
/// next reset, and a line saying so.
#[derive(Debug, Clone)]
pub struct Pool {
    /// The overflow account is in use: every subscription account is spent.
    pub overflow_in_use: bool,
    pub left_pct: f64,
    pub dry: bool,
    pub next_reset: Option<String>,
    pub line: String,
}

pub fn pools(trend: &Value) -> BTreeMap<String, Pool> {
    let mut out = BTreeMap::new();
    for (h, f) in trend["fleets"].as_object().into_iter().flatten() {
        let cap = f["capacity"].as_f64().unwrap_or(0.0);
        if cap <= 0.0 {
            continue;
        }
        let left_pct = f["left"].as_f64().unwrap_or(0.0) / cap * 100.0;
        let n = f["accounts"].as_u64().unwrap_or(0);
        let gap = f["outlook"]["gapHours"].as_f64().unwrap_or(0.0);
        let dry = f["outlook"].is_object() && gap >= 1.0;
        let next_reset = f["nextResetAt"].as_str().map(str::to_string);
        let name = if h == "claude" { "Claude".to_string() } else { h.clone() };
        let line = format!(
            "{name} usage is low: {left_pct:.0}% of the week left across {n} account{}{}",
            if n == 1 { "" } else { "s" },
            next_reset.as_deref().map(|r| format!(", next reset {r}")).unwrap_or_default()
        );
        let overflow_in_use = f["overflow"]["inUse"] == true;
        out.insert(h.clone(), Pool { overflow_in_use, left_pct, dry, next_reset, line });
    }
    out
}

/// Whether a tier pauses, and whether it may carry on, at a pool's state. `spends`: the person chose the session to
/// carry on on the overflow account (`fleetlayer session overflow`, `usage.overflow.sessions`; sc-12809).
pub fn decide(p: &Pausing, harness: &str, tier: u8, pool: &Pool, spends: bool) -> (bool, bool) {
    let Some(t) = p.threshold(harness, tier) else { return (false, true) };
    // A session the person lets spend money keeps running on the overflow account while it's in use.
    if pool.overflow_in_use && spends {
        return (false, true);
    }
    let by_forecast = p.forecast.contains(&tier) && pool.dry;
    let pause = pool.left_pct < t || by_forecast;
    let carry_on = pool.left_pct >= t + p.resume_margin && !by_forecast;
    (pause, carry_on)
}

/// A session's harness, as its pool is named (`claude-code` → `claude`).
fn harness_of(s: &Value) -> Option<String> {
    let h = s["meta"]["harness"].as_str()?;
    Some(h.split('-').next().unwrap_or(h).to_string())
}

fn live(s: &Value) -> bool {
    s["ended"].is_null() && s["meta"]["running"].as_bool().unwrap_or(true)
}

/// The loop: the check every minute, for every tenant with tiers.
pub async fn run(app: Arc<App>) {
    loop {
        tokio::time::sleep(EVERY).await;
        let tenants: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT tenant FROM session_tiers UNION SELECT DISTINCT tenant FROM usage_pauses
             UNION SELECT DISTINCT tenant FROM readings WHERE kind LIKE '%.overflow'",
        )
        .fetch_all(&app.db)
        .await
        .unwrap_or_default();
        for t in tenants {
            if let Err(e) = check(&app, &t, now_ms()).await {
                tracing::warn!(tenant = %t, "the usage pause check failed: {e}");
            }
        }
    }
}

struct Tiered {
    node: String,
    session_id: String,
    tier: u8,
    unpaused: bool,
}

struct Paused {
    node: String,
    session_id: String,
    harness: String,
    tier: u8,
    interrupt_at: Option<i64>,
    /// `overflow`: parked on the overflow account (sc-13039). None: a tier's pause.
    reason: Option<String>,
}

async fn tiered(app: &App, tenant: &str) -> anyhow::Result<Vec<Tiered>> {
    let rows = sqlx::query("SELECT node, session_id, tier, unpaused FROM session_tiers WHERE tenant = ?")
        .bind(tenant)
        .fetch_all(&app.db)
        .await?;
    Ok(rows
        .into_iter()
        .map(|r| Tiered {
            node: r.get(0),
            session_id: r.get(1),
            tier: r.get::<i64, _>(2).clamp(1, 9) as u8,
            unpaused: r.get::<i64, _>(3) != 0,
        })
        .collect())
}

async fn paused_now(app: &App, tenant: &str) -> anyhow::Result<Vec<Paused>> {
    let rows =
        sqlx::query("SELECT node, session_id, harness, tier, interrupt_at, reason FROM usage_pauses WHERE tenant = ?")
            .bind(tenant)
            .fetch_all(&app.db)
            .await?;
    Ok(rows
        .into_iter()
        .map(|r| Paused {
            node: r.get(0),
            session_id: r.get(1),
            harness: r.get(2),
            tier: r.get::<i64, _>(3).clamp(1, 9) as u8,
            interrupt_at: r.get(4),
            reason: r.get(5),
        })
        .collect())
}

/// One check: pause, carry on and interrupt as the pools say now.
pub async fn check(app: &App, tenant: &str, now: i64) -> anyhow::Result<()> {
    check_with(app, tenant, now, settings()).await
}

/// [`check`] with these settings.
pub async fn check_with(app: &App, tenant: &str, now: i64, p: &Pausing) -> anyhow::Result<()> {
    let pools = pools(&crate::usage::current(app, tenant, now).await?);
    let sessions: BTreeMap<(String, String), Value> = crate::db::sessions(&app.db, tenant)
        .await?
        .into_iter()
        .filter_map(|(node, s)| Some(((node, s["sessionId"].as_str()?.to_string()), s)))
        .collect();
    let paused = paused_now(app, tenant).await?;
    let chosen = crate::overflow::chosen(app, tenant).await?;
    let parks = Box::pin(crate::overflow_park::parks(app, tenant, now, &chosen)).await?;
    let is_paused = |node: &str, id: &str| paused.iter().any(|x| x.node == node && x.session_id == id);
    let mut touched: Vec<String> = vec![];
    // Parked on the overflow account: carry on once it may go on (moved, chosen, reopened or reset).
    for x in paused.iter().filter(|x| x.reason.as_deref() == Some(PARKED)) {
        if !parks.contains_key(&(x.node.clone(), x.session_id.clone())) {
            let overflow = chosen.has(&x.node, &x.session_id);
            resume(app, tenant, x, Back::Unparked { overflow }, None).await;
            touched.push(x.node.clone());
        }
    }
    for ((node, id), park) in &parks {
        if is_paused(node, id) {
            continue;
        }
        let Some(s) = sessions.get(&(node.clone(), id.clone())).filter(|s| live(s)) else { continue };
        self::park(app, tenant, node, id, park, s, now).await?;
        touched.push(node.clone());
    }
    // Carry on: the pool is back, or the session is no longer tiered.
    let tiers = tiered(app, tenant).await?;
    for x in paused.iter().filter(|x| x.reason.is_none()) {
        let still = tiers.iter().find(|t| t.node == x.node && t.session_id == x.session_id);
        let left = pools.get(&x.harness).map(|pool| format!("{:.0}% of the week left", pool.left_pct));
        // Why it carries on, as the session is told it: only a pool that's back is "usage is back" (sc-13287).
        let back = match (still, pools.get(&x.harness)) {
            (None, _) => Some(Back::NoTier),
            (Some(t), _) if t.unpaused => Some(Back::ByHand),
            (Some(t), Some(pool)) => {
                decide(p, &x.harness, t.tier, pool, chosen.has(&x.node, &x.session_id)).1.then_some(Back::Recovered)
            }
            // No figures for the pool any more: carry on rather than hold it blind.
            (Some(_), None) => Some(Back::NoFigures),
        };
        if let Some(back) = back {
            resume(app, tenant, x, back, left.as_deref()).await;
            touched.push(x.node.clone());
        }
    }
    // Pause: tiered, live, not carried on by hand, and its pool below the threshold.
    for t in &tiers {
        let Some(s) = sessions.get(&(t.node.clone(), t.session_id.clone())) else { continue };
        let Some(harness) = harness_of(s) else { continue };
        let Some(pool) = pools.get(&harness) else { continue };
        let (pause, _) = decide(p, &harness, t.tier, pool, chosen.has(&t.node, &t.session_id));
        if t.unpaused {
            // Carried on by hand until usage next crosses: the crossing has ended once it wouldn't pause.
            if !pause {
                sqlx::query("UPDATE session_tiers SET unpaused = 0 WHERE tenant = ? AND node = ? AND session_id = ?")
                    .bind(tenant)
                    .bind(&t.node)
                    .bind(&t.session_id)
                    .execute(&app.db)
                    .await?;
            }
            continue;
        }
        if pause
            && live(s)
            && !is_paused(&t.node, &t.session_id)
            && !parks.contains_key(&(t.node.clone(), t.session_id.clone()))
        {
            // Asked to switch to a harness with room, and still within its time: not paused yet.
            if let Some(sw) = p.switch.as_ref().filter(|sw| sw.tiers.contains(&t.tier) && sw.to != harness)
                && let Some(target) = pools.get(&sw.to)
                && p.threshold(&sw.to, t.tier).is_some_and(|th| target.left_pct >= th)
            {
                let asked: Option<i64> = sqlx::query_scalar(
                    "SELECT asked_at FROM usage_switch_asks WHERE tenant = ? AND node = ? AND session_id = ?",
                )
                .bind(tenant)
                .bind(&t.node)
                .bind(&t.session_id)
                .fetch_optional(&app.db)
                .await?;
                match asked {
                    None => {
                        ask_switch(app, tenant, t, &harness, &sw.to, s, pool, now).await?;
                        continue;
                    }
                    Some(at) if now - at < SWITCH_WITHIN => continue,
                    Some(_) => {}
                }
            }
            self::pause(app, tenant, t, &harness, s, pool, now, p.interrupt_after).await?;
            touched.push(t.node.clone());
        }
    }
    // Interrupt: still working when its time is up.
    for x in paused_now(app, tenant).await? {
        if x.interrupt_at.is_none_or(|at| at > now) {
            continue;
        }
        if let Some(s) = sessions.get(&(x.node.clone(), x.session_id.clone()))
            && s["meta"]["status"].as_str() == Some("working")
            && s["meta"]["prompt"].is_null()
        {
            match crate::route::interrupt_for_usage(app, tenant, &x.node, &x.session_id).await {
                Ok(_) => {
                    tracing::info!(node = %x.node, session = %x.session_id, "interrupted a session paused for usage")
                }
                Err(e) => {
                    tracing::info!(node = %x.node, session = %x.session_id, "couldn't interrupt a paused session: {}", e.message)
                }
            }
        }
        sqlx::query("UPDATE usage_pauses SET interrupt_at = NULL WHERE tenant = ? AND node = ? AND session_id = ?")
            .bind(tenant)
            .bind(&x.node)
            .bind(&x.session_id)
            .execute(&app.db)
            .await?;
    }
    touched.sort();
    touched.dedup();
    for node in touched {
        send_set(app, tenant, &node).await;
    }
    sqlx::query(
        "INSERT INTO usage_checks (tenant, at) VALUES (?, ?) ON CONFLICT (tenant) DO UPDATE SET at = excluded.at",
    )
    .bind(tenant)
    .bind(now)
    .execute(&app.db)
    .await?;
    app.links.fleet_touched();
    Ok(())
}

fn name_of(s: &Value, node: &str, id: &str) -> String {
    match s["meta"]["tab"].as_str() {
        Some(t) => format!("{t}@{node}"),
        None => format!("{id}@{node}"),
    }
}

async fn pause(
    app: &App,
    tenant: &str,
    t: &Tiered,
    harness: &str,
    s: &Value,
    pool: &Pool,
    now: i64,
    interrupt_after: Option<i64>,
) -> anyhow::Result<()> {
    let interrupt_at = interrupt_after.map(|d| now + d);
    sqlx::query(
        "INSERT OR REPLACE INTO usage_pauses (tenant, node, session_id, harness, tier, paused_at, interrupt_at, until, why)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(tenant)
    .bind(&t.node)
    .bind(&t.session_id)
    .bind(harness)
    .bind(i64::from(t.tier))
    .bind(now)
    .bind(interrupt_at)
    .bind(&pool.next_reset)
    .bind(&pool.line)
    .execute(&app.db)
    .await?;
    let who = name_of(s, &t.node, &t.session_id);
    let until = pool.next_reset.as_deref().map(|r| format!(" until about {r}")).unwrap_or_default();
    let cut = match interrupt_after {
        Some(ms) => format!(" If you're still working in {} minutes, your turn is interrupted.", ms / MIN),
        None => String::new(),
    };
    let text = format!(
        "{}. You're tier {} (an optional session), so you're paused{until}: park your work now (commit what's done, \
         note where you are and what's next) and stop.{cut} Messages to you are held meanwhile; you'll be told when to \
         carry on, and get them then.",
        pool.line, t.tier
    );
    notify(app, tenant, &t.node, &t.session_id, "usage.paused", text).await;
    publish(app, tenant, "usage.paused", &who, format!("{who} paused for usage (tier {}): {}.", t.tier, pool.line))
        .await;
    tracing::info!(session = %who, tier = t.tier, "paused for usage");
    Ok(())
}

/// The `reason` of a session parked on the overflow account.
const PARKED: &str = "overflow";

/// Park a session on the overflow account that isn't open to it: its turn is interrupted at once (it's spending), and
/// its messages are held.
async fn park(
    app: &App,
    tenant: &str,
    node: &str,
    id: &str,
    p: &crate::overflow_park::Park,
    s: &Value,
    now: i64,
) -> anyhow::Result<()> {
    let line = format!("The overflow account spends extra usage now, and {}", p.why);
    sqlx::query(
        "INSERT OR REPLACE INTO usage_pauses (tenant, node, session_id, harness, tier, paused_at, interrupt_at, until, why, reason)
         VALUES (?, ?, ?, ?, 0, ?, ?, NULL, ?, ?)",
    )
    .bind(tenant)
    .bind(node)
    .bind(id)
    .bind(&p.harness)
    .bind(now)
    .bind(now)
    .bind(&line)
    .bind(PARKED)
    .execute(&app.db)
    .await?;
    let who = name_of(s, node, id);
    let text = format!(
        "{line}: every account is spent, and you're on the overflow account, which pays with extra usage. You're \
         paused: stop now, and park your work (commit what's done, note where you are and what's next). Your turn is \
         interrupted if you're still working. Messages to you are held meanwhile; you'll be told when to carry on, and \
         get them then."
    );
    notify(app, tenant, node, id, "usage.paused", text).await;
    publish(app, tenant, "usage.overflow_parked", &who, format!("{who} paused: {line}.")).await;
    tracing::info!(session = %who, "parked on the overflow account");
    Ok(())
}

/// Why a paused session carries on.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Back {
    /// Its pool is back above its threshold.
    Recovered,
    /// Someone carried it on (`fleetlayer session unpause`) while usage is still low.
    ByHand,
    /// Its tier was taken away, so it never pauses.
    NoTier,
    /// Its pool's figures stopped coming in, so it isn't held blind.
    NoFigures,
    /// Parked on the overflow account, it may go on: chosen for the overflow account (`overflow`), or an account has
    /// room again (another one, or its own after a reset).
    Unparked { overflow: bool },
}

/// What a session carrying on is told first: why, then to carry on.
fn carry_on_text(back: Back, left: Option<&str>) -> String {
    let left = left.map(|l| format!(" ({l})")).unwrap_or_default();
    let why = match back {
        Back::Recovered => format!("Usage is back{left}"),
        Back::ByHand => format!("Someone unpaused you by hand while usage is still low{left}"),
        Back::NoTier => "Your usage tier was removed, so you won't be paused".to_string(),
        Back::NoFigures => "Usage figures stopped arriving, so you're no longer paused".to_string(),
        Back::Unparked { overflow: true } => "The overflow account is open to you".to_string(),
        Back::Unparked { overflow: false } => "An account has room again".to_string(),
    };
    format!("{why}: carry on with your work. Anything sent to you while you were paused follows this.")
}

async fn resume(app: &App, tenant: &str, x: &Paused, back: Back, left: Option<&str>) {
    let s =
        crate::db::session_data(&app.db, tenant, &x.node, &x.session_id).await.ok().flatten().unwrap_or(Value::Null);
    let who = name_of(&s, &x.node, &x.session_id);
    let why = match back {
        Back::ByHand => " (unpaused by hand)".to_string(),
        Back::Unparked { overflow: true } => " (the overflow account is open to it)".to_string(),
        Back::Unparked { overflow: false } => " (an account has room again)".to_string(),
        _ => left.map(|w| format!(" ({w})")).unwrap_or_default(),
    };
    let text = carry_on_text(back, left);
    // Told while still paused, so it's the first thing it reads; then its node hands it what was held.
    if live(&s) {
        notify(app, tenant, &x.node, &x.session_id, "usage.resumed", text).await;
    }
    let _ = sqlx::query("DELETE FROM usage_pauses WHERE tenant = ? AND node = ? AND session_id = ?")
        .bind(tenant)
        .bind(&x.node)
        .bind(&x.session_id)
        .execute(&app.db)
        .await;
    let what = if x.reason.as_deref() == Some(PARKED) {
        "off the overflow account".to_string()
    } else {
        format!("tier {}", x.tier)
    };
    publish(app, tenant, "usage.resumed", &who, format!("{who} carries on{why} ({what}).")).await;
    tracing::info!(session = %who, "carries on after a usage pause");
}

/// Ask a session to switch to `to` instead of pausing (`usage.pause.switch`): it writes its note and runs
/// `fleetlayer session switch`; if it hasn't within [`SWITCH_WITHIN`], it's paused as usual.
async fn ask_switch(
    app: &App,
    tenant: &str,
    t: &Tiered,
    harness: &str,
    to: &str,
    s: &Value,
    pool: &Pool,
    now: i64,
) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT OR REPLACE INTO usage_switch_asks (tenant, node, session_id, harness, asked_at) VALUES (?, ?, ?, ?, ?)",
    )
    .bind(tenant)
    .bind(&t.node)
    .bind(&t.session_id)
    .bind(to)
    .bind(now)
    .execute(&app.db)
    .await?;
    let who = name_of(s, &t.node, &t.session_id);
    let text = format!(
        "{}. You're tier {} (an optional session), and {to} has room, so switch to it instead of pausing: write a \
         handoff note to a file (where things stand, what's next, anything to watch out for), then run `fleetlayer \
         session switch --harness {to} --note-file <file>` and end your turn. {to} takes over in this tab once you're \
         idle. If you haven't switched within {} minutes, you'll be paused instead.",
        pool.line,
        t.tier,
        SWITCH_WITHIN / MIN
    );
    notify(app, tenant, &t.node, &t.session_id, "usage.switch", text).await;
    publish(
        app,
        tenant,
        "usage.switch_asked",
        &who,
        format!("{who} was asked to switch from {harness} to {to}: {}.", pool.line),
    )
    .await;
    Ok(())
}

/// A switch carries the old session's tier to the new one.
pub async fn carry_tier(app: &App, tenant: &str, old_node: &str, old_id: &str, new_node: &str, new_id: &str) {
    let r = sqlx::query(
        "INSERT OR REPLACE INTO session_tiers (tenant, node, session_id, tier, unpaused, set_by, at)
         SELECT tenant, ?, ?, tier, 0, 'switch', ? FROM session_tiers WHERE tenant = ? AND node = ? AND session_id = ?",
    )
    .bind(new_node)
    .bind(new_id)
    .bind(now_ms())
    .bind(tenant)
    .bind(old_node)
    .bind(old_id)
    .execute(&app.db)
    .await;
    if let Err(e) = r {
        tracing::warn!("carrying a switched session's tier: {e}");
    }
}

/// A switch finished: if the usage check asked for it, say so (`usage.switched`).
pub async fn switched(app: &App, tenant: &str, old_node: &str, old_id: &str, to: &str) {
    let asked: Option<String> = sqlx::query_scalar(
        "DELETE FROM usage_switch_asks WHERE tenant = ? AND node = ? AND session_id = ? RETURNING harness",
    )
    .bind(tenant)
    .bind(old_node)
    .bind(old_id)
    .fetch_optional(&app.db)
    .await
    .ok()
    .flatten();
    if let Some(h) = asked {
        publish(app, tenant, "usage.switched", to, format!("{to} took over in {h} after usage ran low.")).await;
    }
}

/// Refuses a sender's message whose subkind names one of the control plane's own usage notices (`usage.`, in any case),
/// so it can't look like one to the agent (sc-10032). It's not what keeps a hold: the node goes by the delivery's
/// usage-notice mark, which only [notify] sets, and never reads the subkind.
pub fn sender_subkind(subkind: Option<&str>) -> Result<(), RpcError> {
    match subkind {
        Some(k) if k.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("usage.")) => Err(RpcError::invalid_params(
            format!("a message can't be sent as {k}: usage.* kinds are Fleetlayer's own usage notices"),
        )),
        _ => Ok(()),
    }
}

/// The control plane's own notice to a session: over its node's link, marked as a usage notice (the only delivery the
/// hold lets through; senders can't set the mark or name a `usage.` subkind) and queued past a session waiting on its
/// person.
pub(crate) async fn notify(app: &App, tenant: &str, node: &str, session_id: &str, subkind: &str, text: String) {
    let d = DeliverRequest {
        name: String::new(),
        delivery_id: format!("{subkind}-{tenant}-{node}-{session_id}-{}", now_ms()),
        deadline_ms: None,
        kind: DeliveryKind::Message,
        subkind: Some(subkind.into()),
        untrusted: false,
        from: From { label: "Fleetlayer's usage check".into(), ..Default::default() },
        text,
        outside_data: false,
        untrusted_sender: false,
        queue: true,
        repeat_key: None,
        outside_token: None,
        address: None,
        usage_notice: true,
        child_last: None,
        session_rules: None,
    };
    if let Err(e) = crate::route::deliver(app, tenant, &format!("{session_id}@{node}"), d).await {
        tracing::info!(%node, session = %session_id, "a usage notice couldn't be delivered: {}", e.message);
    }
}

async fn publish(app: &App, tenant: &str, kind: &str, who: &str, summary: String) {
    let e = Event {
        channel: CHANNEL.into(),
        kind: kind.into(),
        subject: Some(who.into()),
        at: jiff::Timestamp::now(),
        dedupe_key: Some(format!("{kind}:{who}:{}", now_ms())),
        summary,
        body: json!({"session": who}),
    };
    let _ = crate::route::publish(app, tenant, e, "fleetlayer usage check").await;
}

/// A node dropped messages it held for a paused session (`link/usage_dropped`): said as `usage.dropped`, so nothing
/// vanishes silently.
pub async fn dropped(app: &App, tenant: &str, node: &str, d: l::UsageDropped) {
    let s = crate::db::session_data(&app.db, tenant, node, &d.session_id).await.ok().flatten().unwrap_or(Value::Null);
    let who = name_of(&s, node, &d.session_id);
    let why = match d.reason.as_str() {
        "ended" => "it ended while paused",
        "failed" => "they couldn't be handed to it when it carried on",
        _ => "more came than a paused session keeps",
    };
    let from = if d.senders.is_empty() { String::new() } else { format!(" (from {})", d.senders.join(", ")) };
    let summary = format!(
        "{} message{} held for {who} {} dropped{from}: {why}.",
        d.count,
        if d.count == 1 { "" } else { "s" },
        if d.count == 1 { "was" } else { "were" }
    );
    let e = Event {
        channel: CHANNEL.into(),
        kind: "usage.dropped".into(),
        subject: Some(who.clone()),
        at: jiff::Timestamp::now(),
        dedupe_key: Some(format!("usage.dropped:{who}:{}", now_ms())),
        summary,
        body: json!({"session": who, "count": d.count, "senders": d.senders, "reason": d.reason}),
    };
    let _ = crate::route::publish(app, tenant, e, "fleetlayer usage check").await;
}

/// A node's paused sessions, for `link/usage_paused`.
pub async fn set_for(app: &App, tenant: &str, node: &str) -> Vec<PausedSession> {
    sqlx::query("SELECT session_id, until, why FROM usage_pauses WHERE tenant = ? AND node = ? ORDER BY session_id")
        .bind(tenant)
        .bind(node)
        .fetch_all(&app.db)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|r| PausedSession { session_id: r.get(0), until: r.get(1), why: r.get(2) })
        .collect()
}

/// Send a node its whole set of paused sessions (when it changes, and when the node links).
pub async fn send_set(app: &App, tenant: &str, node: &str) {
    let sessions = set_for(app, tenant, node).await;
    if let Some(peer) = app.links.peer(tenant, node).await {
        peer.notify(l::method::USAGE_PAUSED, &l::UsagePaused { sessions });
    }
}

/// A running session a node's caller names for `link/session_tier` or `link/session_overflow`, as the control plane
/// knows it.
pub(crate) struct Named {
    pub node: String,
    pub id: String,
    pub tab: Option<String>,
    /// `<caller>@<from node>`.
    pub caller: String,
    /// The caller is this very session, by session ID, never by tab name: two sessions on a node can share a tab, and one
    /// naming the other isn't acting on itself (sc-9859).
    pub itself: bool,
    /// `<tab or ID>@<node>`, for access control.
    pub target: String,
    /// In what it answers: by ID when it was named by sealed address, so a caller allowed `close` but not `read` learns
    /// no tab.
    pub shown: String,
    pub sealed: bool,
}

/// The running session `to` names (`<tab or ID>@<node>`, a tab or ID on the caller's node, or `@<node>` with a sealed
/// `address`, sc-9581).
pub(crate) async fn named(
    app: &App,
    tenant: &str,
    from_node: &str,
    caller: &str,
    caller_session_id: Option<&str>,
    to: &str,
    address: Option<Value>,
) -> Result<Named, RpcError> {
    let plain = |c: &str| !c.is_empty() && !c.contains([':', '@']);
    if !caller.strip_prefix("plugin:").map_or(plain(caller), plain) {
        return Err(RpcError::invalid_params(format!("{caller} isn't a caller a node can name")));
    }
    let mut to = to.to_string();
    // A session on another node named by sealed address (sc-9581): from here on, by the ID its node answers.
    let sealed = match address {
        Some(address) => {
            let node = to.strip_prefix('@').filter(|n| !n.is_empty() && !n.contains('@'));
            let node = node.ok_or_else(|| RpcError::invalid_params("a sealed address goes to @<node>"))?.to_string();
            let mut id = String::new();
            let caller = format!("{caller}@{from_node}");
            crate::route::unseal_target(app, tenant, &caller, &node, &mut id, Some(&address)).await?;
            to = format!("{id}@{node}");
            true
        }
        None => false,
    };
    let (name, node) = match to.rsplit_once('@') {
        Some((n, node)) if !n.is_empty() => (n.to_string(), node.to_string()),
        _ => (to.clone(), from_node.to_string()),
    };
    let sessions = crate::db::node_sessions(&app.db, tenant, &node).await.map_err(RpcError::internal)?;
    let found: Vec<&Value> = sessions
        .iter()
        .filter(|s| {
            live(s)
                && (s["sessionId"].as_str() == Some(name.as_str()) || s["meta"]["tab"].as_str() == Some(name.as_str()))
        })
        .collect();
    let s = match found.as_slice() {
        [one] => *one,
        [] => return Err(RpcError::no_such(&format!("no running session named '{name}' on {node}"), vec![])),
        _ => return Err(RpcError::refused(format!("{name} is ambiguous on {node}: give its session ID"))),
    };
    let id = s["sessionId"].as_str().unwrap_or_default().to_string();
    let tab = s["meta"]["tab"].as_str().map(str::to_string);
    let caller_at = format!("{caller}@{from_node}");
    let itself = node == from_node && crate::authz::caller_session(caller, caller_session_id) == Some(id.as_str());
    let target = format!("{}@{node}", tab.as_deref().unwrap_or(&id));
    let shown = if sealed { format!("{id}@{node}") } else { target.clone() };
    Ok(Named { node, id, tab, caller: caller_at, itself, target, shown, sealed })
}

/// `link/session_tier`: set a session's tier, or carry a paused one on by hand. A session may set its own; another
/// needs `close` on it.
pub async fn set_tier(
    app: &App,
    tenant: &str,
    from_node: &str,
    mut r: l::SessionTier,
) -> Result<l::SessionTiered, RpcError> {
    if r.tier.is_some_and(|t| !(1..=9).contains(&t)) {
        return Err(RpcError::invalid_params("a tier is 1 (pauses first) to 9"));
    }
    let Named { node, id, tab, caller, itself, target, shown, sealed } =
        named(app, tenant, from_node, &r.caller, r.caller_session_id.as_deref(), &r.to, r.address.take()).await?;
    // A session may make itself pause sooner, never later: raising its own tier (or taking it away, which means it never
    // pauses) or unpausing itself is checked like anyone else's change, as `close` on it (sc-9655). Otherwise an agent in
    // a session approved at tier 2 could make itself tier 9 at once.
    let lowers_only = || async {
        let now: Option<i64> =
            sqlx::query_scalar("SELECT tier FROM session_tiers WHERE tenant = ? AND node = ? AND session_id = ?")
                .bind(tenant)
                .bind(&node)
                .bind(&id)
                .fetch_optional(&app.db)
                .await
                .map_err(|e| RpcError::internal(anyhow::Error::from(e)))?;
        Ok::<_, RpcError>(match (r.tier, now) {
            _ if r.unpause => false,
            // No tier now: it never pauses, so any tier pauses it sooner.
            (Some(_), None) => true,
            (Some(want), Some(now)) => i64::from(want) <= now,
            (None, _) => false,
        })
    };
    // Checked unless it's a session lowering its own tier; then the write below only lowers it (sc-9655).
    let checked = !itself || !lowers_only().await?;
    if checked
        && let Err(e) =
            crate::authz::check_why(app, tenant, &caller, "close", &target, r.justification.as_deref()).await
    {
        return Err(if sealed { crate::route::masked(app, tenant, &caller, &node, &id, e).await } else { e });
    }
    let now = now_ms();
    if r.unpause {
        let n = sqlx::query("UPDATE session_tiers SET unpaused = 1 WHERE tenant = ? AND node = ? AND session_id = ?")
            .bind(tenant)
            .bind(&node)
            .bind(&id)
            .execute(&app.db)
            .await
            .map_err(|e| RpcError::internal(anyhow::Error::from(e)))?
            .rows_affected();
        if n == 0 {
            return Err(RpcError::refused(format!("{shown} has no tier, so it never pauses")));
        }
    } else {
        match r.tier {
            Some(t) => {
                // Unchecked, it may only lower the tier as it stands when written, so a change made meanwhile (a person
                // lowering it) is never undone by one read before it.
                let n = sqlx::query(
                    "INSERT INTO session_tiers (tenant, node, session_id, tier, unpaused, set_by, at) VALUES (?, ?, ?, ?, 0, ?, ?)
                     ON CONFLICT (tenant, node, session_id) DO UPDATE SET tier = excluded.tier, set_by = excluded.set_by,
                     at = excluded.at WHERE ? OR session_tiers.tier >= excluded.tier",
                )
                .bind(tenant)
                .bind(&node)
                .bind(&id)
                .bind(i64::from(t))
                .bind(&caller)
                .bind(now)
                .bind(checked)
                .execute(&app.db)
                .await
                .map_err(|e| RpcError::internal(anyhow::Error::from(e)))?
                .rows_affected();
                if n == 0 {
                    return Err(RpcError::refused(format!(
                        "{shown}'s tier was lowered meanwhile: setting it higher needs `close` on it"
                    )));
                }
            }
            None => {
                sqlx::query("DELETE FROM session_tiers WHERE tenant = ? AND node = ? AND session_id = ?")
                    .bind(tenant)
                    .bind(&node)
                    .bind(&id)
                    .execute(&app.db)
                    .await
                    .map_err(|e| RpcError::internal(anyhow::Error::from(e)))?;
            }
        }
    }
    // Act on it now rather than within the minute.
    if let Err(e) = check(app, tenant, now).await {
        tracing::warn!("the usage pause check after a tier change failed: {e}");
    }
    let paused = set_for(app, tenant, &node).await.iter().any(|p| p.session_id == id);
    let tier: Option<i64> =
        sqlx::query_scalar("SELECT tier FROM session_tiers WHERE tenant = ? AND node = ? AND session_id = ?")
            .bind(tenant)
            .bind(&node)
            .bind(&id)
            .fetch_optional(&app.db)
            .await
            .map_err(|e| RpcError::internal(anyhow::Error::from(e)))?;
    Ok(l::SessionTiered { node, session_id: id, tab, tier: tier.map(|t| t as u8), paused })
}

/// A tier for a session its starter just started (`POST /v1/sessions/start`'s `tier`): their start was checked
/// already, so no `close` is asked for.
pub async fn tier_new_session(
    app: &App,
    tenant: &str,
    node: &str,
    session_id: &str,
    tier: u8,
    set_by: &str,
) -> anyhow::Result<()> {
    anyhow::ensure!((1..=9).contains(&tier), "a tier is 1 (pauses first) to 9");
    let now = now_ms();
    sqlx::query(
        "INSERT INTO session_tiers (tenant, node, session_id, tier, unpaused, set_by, at) VALUES (?, ?, ?, ?, 0, ?, ?)
         ON CONFLICT (tenant, node, session_id) DO UPDATE SET tier = excluded.tier, unpaused = 0,
         set_by = excluded.set_by, at = excluded.at",
    )
    .bind(tenant)
    .bind(node)
    .bind(session_id)
    .bind(i64::from(tier))
    .bind(set_by)
    .bind(now)
    .execute(&app.db)
    .await?;
    check(app, tenant, now).await
}

/// Each session's tier and pause, for `/v1/fleet`: `usageTier`, and `pausedForUsage` `{since, until, why}`.
pub async fn mark_sessions(app: &App, tenant: &str, sessions: &mut [Value]) -> anyhow::Result<()> {
    let tiers: BTreeMap<(String, String), i64> =
        sqlx::query("SELECT node, session_id, tier FROM session_tiers WHERE tenant = ?")
            .bind(tenant)
            .fetch_all(&app.db)
            .await?
            .into_iter()
            .map(|r| ((r.get(0), r.get(1)), r.get(2)))
            .collect();
    let paused: BTreeMap<(String, String), Value> =
        sqlx::query("SELECT node, session_id, paused_at, until, why FROM usage_pauses WHERE tenant = ?")
            .bind(tenant)
            .fetch_all(&app.db)
            .await?
            .into_iter()
            .map(|r| {
                let since = jiff::Timestamp::from_millisecond(r.get(2)).map(|t| t.to_string()).unwrap_or_default();
                (
                    (r.get(0), r.get(1)),
                    json!({"since": since, "until": r.get::<Option<String>, _>(3), "why": r.get::<String, _>(4)}),
                )
            })
            .collect();
    for s in sessions.iter_mut() {
        let key = (
            s["node"].as_str().unwrap_or_default().to_string(),
            s["sessionId"].as_str().unwrap_or_default().to_string(),
        );
        if let Some(t) = tiers.get(&key) {
            s["usageTier"] = json!(t);
        }
        if let Some(p) = paused.get(&key) {
            s["pausedForUsage"] = p.clone();
        }
    }
    Ok(())
}

/// For `/healthz`: the check stopped while sessions are paused (they'd stay paused for good).
pub async fn problems(db: &crate::db::Db) -> Vec<String> {
    let paused: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM usage_pauses").fetch_one(db).await.unwrap_or(0);
    // An overflow account in use (released by its hub in the last hour): the check is what parks sessions on it.
    let overflow: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM readings WHERE kind LIKE '%.overflow' AND json_extract(data, '$.released') = 1 AND at > ?",
    )
    .bind(now_ms() - 60 * MIN)
    .fetch_one(db)
    .await
    .unwrap_or(0);
    if paused == 0 && overflow == 0 {
        return vec![];
    }
    let last: Option<i64> = sqlx::query_scalar("SELECT MAX(at) FROM usage_checks").fetch_one(db).await.unwrap_or(None);
    if paused == 0 {
        return match last {
            Some(at) if now_ms() - at <= STALE => vec![],
            _ => vec![
                "the usage pause check isn't running while the overflow account is in use: sessions it isn't open to \
                 would spend extra usage"
                    .to_string(),
            ],
        };
    }
    match last {
        Some(at) if now_ms() - at <= STALE => vec![],
        Some(at) => vec![format!(
            "the usage pause check last ran {} minutes ago: {paused} paused session{} won't carry on",
            (now_ms() - at) / MIN,
            if paused == 1 { "" } else { "s" }
        )],
        None => vec![format!("the usage pause check hasn't run: {paused} paused sessions won't carry on")],
    }
}

#[cfg(test)]
mod tests;
