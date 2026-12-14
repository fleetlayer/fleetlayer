//! Messages from outside agents that wait for their session (sc-12802). A message the policy allows, to a session that
//! isn't running (its machine asleep, its agent stopped), waits on the plane for up to [`WAIT_MS`] instead of being
//! refused, so a sleeping Mac doesn't lose what the outside agent asked.
//!
//! - **Bounded.** At most [`PER_AGENT`] messages wait for one agent and [`PER_TARGET`] for one session. Past either,
//!   the agent hears "that agent isn't running; try again later".
//! - **Decided again.** Every [`ROUND`] the plane tries each waiting message whose session is running again, through
//!   the policy, its limits and its session rules, as if it were sent now: a rule taken away in the meantime stops it,
//!   so a waiting message is never a ticket.
//! - **Answered.** A message delivered late can be answered as any other. One that expires or is refused on a retry
//!   leaves a line in the agent's inbox, from `fleetlayer`, naming the message.
//! - **Deleted.** The text goes with its row once it's delivered, refused or expired, with `secure_delete` on.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use fleetlayer_protocol::rpc::{RpcError, code};
use sqlx::Row;

use crate::App;
use crate::db::{Db, now_ms};
use crate::outside_agents::OutsideAgent;

/// How long a message waits for its session.
pub const WAIT_MS: i64 = 24 * 3600 * 1000;
/// Messages waiting at once for one outside agent, and for one session.
pub const PER_AGENT: i64 = 20;
pub const PER_TARGET: i64 = 5;
/// How often the waiting messages are tried again.
pub const ROUND: Duration = Duration::from_secs(30);

/// What a refusal to wait says.
pub const NOT_RUNNING: &str = "that agent isn't running, and you have as many messages waiting as you may: try later";

/// Whether a delivery's refusal means only that the session isn't there now: not running, or its machine away. A
/// message that may have arrived never waits (it would arrive twice).
pub fn waitable(e: &RpcError) -> bool {
    e.code == code::NOT_HERE && !e.data.as_ref().is_some_and(|d| d["mayHaveArrived"] == true)
}

/// Keep message `id` from `agent` to `to` until its session runs, within the limits. Answers whether it waits.
pub async fn hold(db: &Db, agent: &OutsideAgent, id: &str, to: &str, text: &str) -> Result<(), RpcError> {
    let mut tx = db.begin().await.map_err(RpcError::internal)?;
    let (mine, theirs): (i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COALESCE(SUM(lower(to_address) = lower(?)), 0) FROM outside_waiting WHERE agent_id = ?",
    )
    .bind(to)
    .bind(&agent.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(RpcError::internal)?;
    if mine >= PER_AGENT || theirs >= PER_TARGET {
        return Err(RpcError::not_here(NOT_RUNNING));
    }
    sqlx::query("INSERT INTO outside_waiting (id, agent_id, to_address, text, until, at) VALUES (?, ?, ?, ?, ?, ?)")
        .bind(id)
        .bind(&agent.id)
        .bind(to)
        .bind(text)
        .bind(now_ms() + WAIT_MS)
        .bind(now_ms())
        .execute(&mut *tx)
        .await
        .map_err(RpcError::internal)?;
    sqlx::query("UPDATE outside_sent SET state = 'waiting' WHERE id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(RpcError::internal)?;
    tx.commit().await.map_err(RpcError::internal)?;
    Ok(())
}

/// Whether message `id` is waiting for its session.
pub async fn is_waiting(db: &Db, id: &str) -> bool {
    sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM outside_waiting WHERE id = ?")
        .bind(id)
        .fetch_one(db)
        .await
        .is_ok_and(|n| n > 0)
}

/// When the last round finished (milliseconds; 0 before the first): its heartbeat, which `/healthz` reads.
static LAST_ROUND: AtomicI64 = AtomicI64::new(0);
/// When the loop started (0 when it isn't running here, as in a command).
static STARTED: AtomicI64 = AtomicI64::new(0);

/// Try the waiting messages again every [`ROUND`], for as long as the plane runs.
pub async fn run(app: Arc<App>) {
    STARTED.store(now_ms(), Ordering::Relaxed);
    loop {
        tokio::time::sleep(ROUND).await;
        match tokio::time::timeout(ROUND * 4, round(&app)).await {
            Ok(Ok(())) => LAST_ROUND.store(now_ms(), Ordering::Relaxed),
            Ok(Err(e)) => tracing::warn!("trying outside agents' waiting messages again: {e}"),
            Err(_) => tracing::warn!("trying outside agents' waiting messages again took over {:?}", ROUND * 4),
        }
    }
}

/// The addresses last sent to each linked node, by (tenant, node): a node's list goes again when it changes.
type Sent = std::collections::HashMap<(String, String), Vec<String>>;
static SENT: std::sync::Mutex<Option<Sent>> = std::sync::Mutex::new(None);

/// Send `node` its tenant's outside agents' addresses, if they aren't what it last had (always when `fresh`, a new
/// link). Admin commands change the list from another process, so each round checks it.
pub async fn push_addresses(app: &App, tenant: &str, node: &str, fresh: bool) {
    let addresses = match crate::outside_agents::list(&app.db, tenant).await {
        Ok(l) => l.into_iter().map(|a| format!("{}@{}", a.name, a.label).to_lowercase()).collect::<Vec<_>>(),
        Err(e) => {
            tracing::warn!(node, "reading the outside agents to send a node: {e}");
            return;
        }
    };
    let key = (tenant.to_string(), node.to_string());
    {
        let mut sent = SENT.lock().unwrap_or_else(|e| e.into_inner());
        let sent = sent.get_or_insert_with(Default::default);
        if !fresh && sent.get(&key) == Some(&addresses) {
            return;
        }
        sent.insert(key, addresses.clone());
    }
    if let Some(peer) = app.links.peer(tenant, node).await {
        peer.notify(fleetlayer_protocol::link::method::OUTSIDE_AGENTS, &serde_json::json!({"addresses": addresses}));
    }
}

/// One round: send nodes the outside agents' addresses that changed, expire what has waited a day, and try again each
/// message whose session is running.
pub async fn round(app: &App) -> anyhow::Result<()> {
    for (tenant, node) in app.links.welcomed_nodes().await {
        push_addresses(app, &tenant, &node, false).await;
    }
    let rows = sqlx::query("SELECT id, agent_id, to_address, text, until FROM outside_waiting ORDER BY at")
        .fetch_all(&app.db)
        .await?;
    if rows.is_empty() {
        return Ok(());
    }
    let linked = app.links.welcomed_nodes().await;
    for r in rows {
        let (id, agent_id, to, text, until): (String, String, String, String, i64) =
            (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4));
        let Some(agent) = crate::outside_agents::by_id(&app.db, &agent_id).await? else { continue };
        if now_ms() > until {
            end(&app.db, &agent, &id, "expired", Some(&format!("{to} didn't start within a day"))).await?;
            continue;
        }
        let Some((tab, node)) = crate::route::split_target(&to) else { continue };
        if !linked.iter().any(|(t, n)| t == &agent.tenant && n.eq_ignore_ascii_case(node))
            || !running(&app.db, &agent.tenant, node, tab).await
        {
            continue;
        }
        match crate::outside_agents::deliver(app, &agent, &to, text, &id).await {
            Ok(()) => {
                let to_session = crate::db::session_subject(&app.db, &agent.tenant, &to).await;
                delete(&app.db, &id).await?;
                crate::outside_inbox::finish(&app.db, &id, to_session.as_deref(), true).await?;
            }
            Err(e) if waitable(&e) => {}
            Err(e) => {
                let why = if e.code == code::REFUSED {
                    "you can't send messages to that agent any more".to_string()
                } else {
                    "it couldn't be delivered".to_string()
                };
                tracing::info!("an outside agent's waiting message {id} wasn't delivered: {}", e.message);
                end(&app.db, &agent, &id, "failed", Some(&why)).await?;
            }
        }
    }
    Ok(())
}

/// Whether the session `tab` on `node` is one the plane knows and hasn't ended.
async fn running(db: &Db, tenant: &str, node: &str, tab: &str) -> bool {
    let Ok(sessions) = crate::db::sessions(db, tenant).await else { return false };
    sessions.iter().any(|(n, data)| {
        n.eq_ignore_ascii_case(node)
            && data.get("ended").is_none_or(serde_json::Value::is_null)
            && data.pointer("/meta/tab").and_then(serde_json::Value::as_str) == Some(tab)
    })
}

/// Stop message `id` waiting, in `state`, telling the agent why in its inbox.
async fn end(db: &Db, agent: &OutsideAgent, id: &str, state: &str, why: Option<&str>) -> anyhow::Result<()> {
    let to: Option<String> =
        sqlx::query_scalar("SELECT to_address FROM outside_waiting WHERE id = ?").bind(id).fetch_optional(db).await?;
    delete(db, id).await?;
    sqlx::query("UPDATE outside_sent SET state = ? WHERE id = ?").bind(state).bind(id).execute(db).await?;
    if let (Some(to), Some(why)) = (to, why) {
        let text = format!("Your message {id} to {to} wasn't delivered: {why}.");
        crate::outside_inbox::note(db, agent, id, &text).await?;
    }
    Ok(())
}

/// Delete a waiting message's row, and with it its text, with `secure_delete` on.
async fn delete(db: &Db, id: &str) -> anyhow::Result<()> {
    let mut conn = db.acquire().await?;
    sqlx::query("PRAGMA secure_delete = ON").execute(&mut *conn).await?;
    let r = sqlx::query("DELETE FROM outside_waiting WHERE id = ?").bind(id).execute(&mut *conn).await;
    sqlx::query("PRAGMA secure_delete = OFF").execute(&mut *conn).await?;
    r?;
    Ok(())
}

/// What `/healthz` reports degraded: waiting messages haven't been tried for three rounds and more, so a session that
/// started may not be getting them.
pub fn problems() -> Vec<String> {
    let (last, started, now) = (LAST_ROUND.load(Ordering::Relaxed), STARTED.load(Ordering::Relaxed), now_ms());
    let since = if last == 0 { started } else { last };
    let late = 6 * ROUND.as_millis() as i64;
    if since == 0 || now - since <= late {
        return vec![];
    }
    vec![format!(
        "outside agents' waiting messages haven't been tried again for {} s: sessions that started may not get them",
        (now - since) / 1000
    )]
}
