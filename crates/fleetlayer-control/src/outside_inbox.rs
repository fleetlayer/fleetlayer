//! Answers to an outside agent (sc-12802). A session answers a message an outside agent sent it with `fleetlayer msg
//! send --to kiwi@muse --reply-to m_...`; the answer waits in the agent's inbox on the plane, which the agent reads
//! through the door (`crate::door`) and its person reads with `fleetlayer admin outside-agent inbox`.
//!
//! - **What the agent sent** is kept in `outside_sent`, by the ID the door gave it: who it reached and how many answers
//!   it has had. An answer must name one sent to the answering session in the last day, and each takes at most
//!   [`REPLIES_PER_MESSAGE`] answers: one message mustn't open a channel a steered session could stream anything down.
//!   A rule naming the agent allows any message, as before.
//! - **The inbox** is keyed by the agent's ID, never its address, so a removed and re-added agent starts empty. Each row
//!   carries the sender's address, which the plane vouches for, and the label its node gives it.
//! - **Both are kept [`KEEP_DAYS`] days**, deleted with `secure_delete` on, then the WAL is checkpointed, so deleted text
//!   isn't left in free pages or the -wal file. Backups keep what they copied.

use std::sync::atomic::{AtomicI64, Ordering};

use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};
use sqlx::Row;

use crate::db::{Db, now_ms};
use crate::outside_agents::OutsideAgent;

/// How long what an outside agent sent and its inbox are kept.
pub const KEEP_DAYS: i64 = 14;
/// Answers one message from an outside agent may have, without a rule that names the agent.
pub const REPLIES_PER_MESSAGE: i64 = 5;
/// Answers kept in one agent's inbox, and their total size: past either, the oldest go.
pub const INBOX_ROWS: i64 = 500;
pub const INBOX_BYTES: i64 = 4 * 1024 * 1024;
/// Answers the door hands over at once.
pub const PAGE: i64 = 50;
/// Messages from one outside agent kept at once (in [`KEEP_DAYS`] days).
pub const SENT_MAX: i64 = 10_000;
/// How long a send may stay unfinished before a retry under its ID is decided again.
pub const STUCK_MS: i64 = 2 * 60 * 1000;
/// The longest ID an outside agent may give its own message.
pub const CLIENT_ID_MAX: usize = 64;
/// The longest an `inbox` read may wait for something new, in seconds.
pub const WAIT_MAX_SECS: u64 = 25;

/// Woken whenever anything lands in any outside agent's inbox, so a read waiting for new answers looks again.
static ARRIVED: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// An outside agent's own ID for a message: `[A-Za-z0-9._-]`, 1 to [`CLIENT_ID_MAX`] characters.
pub fn check_client_id(id: &str) -> Result<(), String> {
    let ok = !id.is_empty()
        && id.len() <= CLIENT_ID_MAX
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if ok {
        Ok(())
    } else {
        Err(format!("a message's own ID is 1 to {CLIENT_ID_MAX} letters, digits, dots, dashes or underscores"))
    }
}

/// What a message from an outside agent becomes before it's delivered.
pub enum Begun {
    /// A new message (or a retry of one that failed): deliver it under this ID.
    Deliver(String),
    /// The same ID, text and target as one already delivered: nothing more is sent.
    Already(String),
}

/// Record a message `agent` is about to send to `to`, before it's delivered. With the agent's own `client_id`, a retry
/// of a delivered message answers its ID unchecked (it tells the agent nothing new), a retry of a failed one is
/// delivered again (checked again by the caller), and the same ID with another text or target is refused. Two retries
/// at once can't both deliver: the second finds the first one's row.
pub async fn begin(
    db: &Db,
    agent: &OutsideAgent,
    client_id: Option<&str>,
    to: &str,
    text: &str,
) -> Result<Begun, RpcError> {
    let sha = crate::db::hash(text);
    if let Some(c) = client_id {
        check_client_id(c).map_err(RpcError::invalid_params)?;
        let row = sqlx::query(
            "SELECT id, text_sha256, to_address, state FROM outside_sent WHERE agent_id = ? AND client_id = ?",
        )
        .bind(&agent.id)
        .bind(c)
        .fetch_optional(db)
        .await
        .map_err(RpcError::internal)?;
        if let Some(row) = row {
            let (id, was_sha, was_to, state): (String, String, String, String) =
                (row.get(0), row.get(1), row.get(2), row.get(3));
            if was_sha != sha || was_to != to {
                return Err(RpcError::refused(format!(
                    "conflict: the ID {c} was used for another message; give this one a new ID"
                )));
            }
            let stuck: bool = sqlx::query_scalar("SELECT state = 'sending' AND at < ? FROM outside_sent WHERE id = ?")
                .bind(now_ms() - STUCK_MS)
                .bind(&id)
                .fetch_one(db)
                .await
                .map_err(RpcError::internal)?;
            return match state.as_str() {
                // Waiting for its session is as good as sent: it's delivered once, when the session runs.
                "sent" | "waiting" => Ok(Begun::Already(id)),
                "sending" if !stuck => Err(RpcError::new(
                    fleetlayer_protocol::rpc::code::BUSY,
                    format!("the message {c} is being sent now: try again in a moment"),
                )),
                _ => {
                    // A send that never finished (its request dropped, the plane restarted) counts as failed after
                    // STUCK_MS, so its ID isn't blocked until the prune.
                    let r = sqlx::query(
                        "UPDATE outside_sent SET state = 'sending', at = ?1 WHERE id = ?2
                         AND (state IN ('failed', 'expired') OR (state = 'sending' AND at < ?1 - ?3))",
                    )
                    .bind(now_ms())
                    .bind(&id)
                    .bind(STUCK_MS)
                    .execute(db)
                    .await
                    .map_err(RpcError::internal)?;
                    if r.rows_affected() == 0 {
                        return Err(RpcError::new(
                            fleetlayer_protocol::rpc::code::BUSY,
                            format!("the message {c} is being sent now: try again in a moment"),
                        ));
                    }
                    Ok(Begun::Deliver(id))
                }
            };
        }
    }
    let kept: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM outside_sent WHERE agent_id = ?")
        .bind(&agent.id)
        .fetch_one(db)
        .await
        .map_err(RpcError::internal)?;
    if kept >= SENT_MAX {
        return Err(RpcError::new(
            fleetlayer_protocol::rpc::code::RATE_LIMITED,
            format!("you've sent {SENT_MAX} messages in the last {KEEP_DAYS} days: try again later"),
        ));
    }
    let id = format!("m_{}", crate::outside_agents::random_base62(16));
    let r = sqlx::query(
        "INSERT INTO outside_sent (id, agent_id, client_id, text_sha256, to_address, state, at)
         VALUES (?, ?, ?, ?, ?, 'sending', ?) ON CONFLICT DO NOTHING",
    )
    .bind(&id)
    .bind(&agent.id)
    .bind(client_id)
    .bind(&sha)
    .bind(to)
    .bind(now_ms())
    .execute(db)
    .await
    .map_err(RpcError::internal)?;
    if r.rows_affected() == 0 {
        // Another request with the same client ID got in between: it delivers, this one doesn't.
        return Err(RpcError::new(
            fleetlayer_protocol::rpc::code::BUSY,
            "a message with that ID is being sent now: try again in a moment",
        ));
    }
    Ok(Begun::Deliver(id))
}

/// How the delivery of message `id` ended: sent to the session `to_session` (its ID, when the plane knows it), or failed
/// (a retry with the same client ID tries again, checked again).
pub async fn finish(db: &Db, id: &str, to_session: Option<&str>, sent: bool) -> anyhow::Result<()> {
    // A failed message without the agent's own ID can't be retried under it: nothing to keep.
    if !sent {
        sqlx::query("DELETE FROM outside_sent WHERE id = ? AND client_id IS NULL").bind(id).execute(db).await?;
    }
    sqlx::query("UPDATE outside_sent SET state = ?, to_session = ? WHERE id = ?")
        .bind(if sent { "sent" } else { "failed" })
        .bind(to_session)
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// Send `text` from the session `from` (`<tab>@<node>`, in `home`) to the outside agent at `to`. With `reply_to`, an
/// answer to that message: allowed by default when the message went to this session within the reply window and has
/// had fewer than [`REPLIES_PER_MESSAGE`] answers, forbids and limits still deciding. Without one, only a rule that
/// names the agent allows it. Either way it lands in the agent's inbox, under `from` and its node's `title` for it.
pub async fn answer(
    app: &crate::App,
    home: &str,
    from: &str,
    title: &str,
    agent: &OutsideAgent,
    reply_to: Option<&str>,
    text: &str,
) -> Result<(), RpcError> {
    if text.len() > crate::outside_agents::OUTSIDE_AGENT_MAX_TEXT {
        return Err(RpcError::invalid_params(format!(
            "a message to an outside agent is at most {} KiB",
            crate::outside_agents::OUTSIDE_AGENT_MAX_TEXT / 1024
        )));
    }
    let to = agent.address();
    let counted = match reply_to {
        Some(id) => {
            if !answerable(&app.db, home, agent, from, id).await.map_err(RpcError::internal)? {
                return Err(RpcError::refused(format!(
                    "{id} isn't a message {to} sent you in the last day that may still be answered (each takes at \
                     most {REPLIES_PER_MESSAGE} answers): writing to {to} otherwise takes a rule that names it"
                )));
            }
            crate::authz::check_outside_reply(app, home, from, &to).await?;
            Some(id)
        }
        None => {
            crate::authz::check_why(app, home, from, "message", &to, None).await?;
            None
        }
    };
    crate::authz::within_limits(app, home, from, &to).await?;
    store(&app.db, agent, from, title, counted, text).await.map_err(RpcError::internal)?;
    if let Some(id) = counted {
        let e = crate::audit::Entry {
            decision: "allowed".into(),
            subject: from.into(),
            verb: "outside_agent.reply".into(),
            target: to.clone(),
            reason: format!("reply to {id}"),
        };
        let _ = app.audit.record(&app.db, home, e).await;
    }
    Ok(())
}

/// Whether `from` may answer message `id` of `agent`: it went to `from` (by session ID where the plane knows one, else
/// by address) within the reply window, and has answers left.
async fn answerable(db: &Db, home: &str, agent: &OutsideAgent, from: &str, id: &str) -> anyhow::Result<bool> {
    let row = sqlx::query(
        "SELECT to_address, to_session, replies FROM outside_sent WHERE id = ? AND agent_id = ? AND state = 'sent' AND at > ?",
    )
    .bind(id)
    .bind(&agent.id)
    .bind(now_ms() - crate::acl::REPLY_WINDOW_MS)
    .fetch_optional(db)
    .await?;
    let Some(row) = row else { return Ok(false) };
    let (to_address, to_session, replies): (String, Option<String>, i64) = (row.get(0), row.get(1), row.get(2));
    if replies >= REPLIES_PER_MESSAGE {
        return Ok(false);
    }
    Ok(match to_session {
        Some(s) => crate::db::session_subject(db, home, from).await.is_some_and(|f| f == s),
        None => to_address.eq_ignore_ascii_case(from),
    })
}

/// Put an answer in `agent`'s inbox, counting it against the message it answers, and drop the oldest past the inbox's
/// limits: all in one transaction, so a sixth answer at once can't slip in.
async fn store(
    db: &Db,
    agent: &OutsideAgent,
    from: &str,
    title: &str,
    reply_to: Option<&str>,
    text: &str,
) -> anyhow::Result<()> {
    let mut tx = db.begin().await?;
    if let Some(id) = reply_to {
        let r =
            sqlx::query("UPDATE outside_sent SET replies = replies + 1 WHERE id = ? AND agent_id = ? AND replies < ?")
                .bind(id)
                .bind(&agent.id)
                .bind(REPLIES_PER_MESSAGE)
                .execute(&mut *tx)
                .await?;
        anyhow::ensure!(r.rows_affected() == 1, "{id} has had all the answers it may have");
    }
    sqlx::query(
        "INSERT INTO outside_inbox (agent_id, from_address, from_title, in_reply_to, text, at) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&agent.id)
    .bind(from)
    .bind(title)
    .bind(reply_to)
    .bind(text)
    .bind(now_ms())
    .execute(&mut *tx)
    .await?;
    sqlx::query("PRAGMA secure_delete = ON").execute(&mut *tx).await?;
    // The newest rows that fit both limits stay.
    sqlx::query(
        "DELETE FROM outside_inbox WHERE agent_id = ?1 AND id < COALESCE((
            SELECT MIN(id) FROM (
                SELECT id, SUM(length(text)) OVER (ORDER BY id DESC) AS total,
                       ROW_NUMBER() OVER (ORDER BY id DESC) AS n
                FROM outside_inbox WHERE agent_id = ?1
            ) WHERE total <= ?2 AND n <= ?3), 0)",
    )
    .bind(&agent.id)
    .bind(INBOX_BYTES)
    .bind(INBOX_ROWS)
    .execute(&mut *tx)
    .await?;
    sqlx::query("PRAGMA secure_delete = OFF").execute(&mut *tx).await?;
    tx.commit().await?;
    ARRIVED.notify_waiters();
    Ok(())
}

/// A line from Fleetlayer itself in `agent`'s inbox about its message `id` (one that waited and wasn't delivered).
pub async fn note(db: &Db, agent: &OutsideAgent, id: &str, text: &str) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO outside_inbox (agent_id, from_address, from_title, in_reply_to, text, at) VALUES (?, 'fleetlayer', 'Fleetlayer', ?, ?, ?)",
    )
    .bind(&agent.id)
    .bind(id)
    .bind(text)
    .bind(now_ms())
    .execute(db)
    .await?;
    ARRIVED.notify_waiters();
    Ok(())
}

/// [`read`], waiting up to `wait` for an answer after `after` when there's none yet.
pub async fn read_waiting(
    db: &Db,
    agent_id: &str,
    after: i64,
    wait: std::time::Duration,
) -> anyhow::Result<Vec<Value>> {
    let until = tokio::time::Instant::now() + wait.min(std::time::Duration::from_secs(WAIT_MAX_SECS));
    loop {
        // Listening before reading, so an answer stored between the two still wakes it.
        let arrived = ARRIVED.notified();
        tokio::pin!(arrived);
        arrived.as_mut().enable();
        let list = read(db, agent_id, after).await?;
        if !list.is_empty() || tokio::time::Instant::now() >= until {
            return Ok(list);
        }
        if tokio::time::timeout_at(until, arrived).await.is_err() {
            return Ok(list);
        }
    }
}

/// `agent`'s answers after row `after`, oldest first, at most [`PAGE`].
pub async fn read(db: &Db, agent_id: &str, after: i64) -> anyhow::Result<Vec<Value>> {
    let rows = sqlx::query(
        "SELECT id, from_address, from_title, in_reply_to, text, at FROM outside_inbox
         WHERE agent_id = ? AND id > ? ORDER BY id LIMIT ?",
    )
    .bind(agent_id)
    .bind(after)
    .bind(PAGE)
    .fetch_all(db)
    .await?;
    Ok(rows
        .iter()
        .map(|r| {
            json!({
                "id": r.get::<i64, _>(0),
                "from": r.get::<String, _>(1),
                "fromTitle": r.get::<String, _>(2),
                "inReplyTo": r.get::<Option<String>, _>(3),
                "text": r.get::<String, _>(4),
                "at": r.get::<i64, _>(5),
            })
        })
        .collect())
}

/// Delete `agent_id`'s messages and inbox, with `secure_delete` on: in `tx`, the agent's removal.
pub async fn forget(tx: &mut sqlx::SqliteConnection, agent_id: &str) -> anyhow::Result<()> {
    sqlx::query("PRAGMA secure_delete = ON").execute(&mut *tx).await?;
    sqlx::query("DELETE FROM outside_inbox WHERE agent_id = ?").bind(agent_id).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM outside_waiting WHERE agent_id = ?").bind(agent_id).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM outside_sent WHERE agent_id = ?").bind(agent_id).execute(&mut *tx).await?;
    sqlx::query("PRAGMA secure_delete = OFF").execute(&mut *tx).await?;
    Ok(())
}

/// Empty `agent`'s inbox, with `secure_delete` on, as `by` (audited as `outside_agent.inbox_clear`). Its sent messages
/// stay, so answers to them still arrive. Answers how many were deleted.
pub async fn clear(db: &Db, tenant: &str, agent: &OutsideAgent, by: &str) -> anyhow::Result<u64> {
    let mut tx = db.begin().await?;
    sqlx::query("PRAGMA secure_delete = ON").execute(&mut *tx).await?;
    let n = sqlx::query("DELETE FROM outside_inbox WHERE agent_id = ?").bind(&agent.id).execute(&mut *tx).await;
    sqlx::query("PRAGMA secure_delete = OFF").execute(&mut *tx).await?;
    let n = n?.rows_affected();
    crate::people::log(&mut *tx, tenant, by, "outside_agent.inbox_clear", &agent.address(), &format!("{n} answers"))
        .await?;
    tx.commit().await?;
    if n > 0 {
        sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)").execute(db).await?;
    }
    Ok(n)
}

/// When the hourly prune started (milliseconds; 0 when it isn't running here, as in a command).
static WATCHED_FROM: AtomicI64 = AtomicI64::new(0);

/// The hourly prune is starting: from now on, `/healthz` expects [`prune`] to finish every hour.
pub fn watch() {
    WATCHED_FROM.store(now_ms(), Ordering::Relaxed);
}

/// When [`prune`] last finished (milliseconds; 0 before it first runs): its heartbeat, which `/healthz` reads.
static LAST_PRUNE: AtomicI64 = AtomicI64::new(0);

/// Delete what outside agents sent and their answers older than [`KEEP_DAYS`], with `secure_delete` on, then checkpoint
/// the WAL so the deleted text doesn't wait in the -wal file. Run hourly (`status::prune_events`).
pub async fn prune(db: &Db) -> anyhow::Result<u64> {
    let before = now_ms() - KEEP_DAYS * 24 * 3600 * 1000;
    let mut conn = db.acquire().await?;
    sqlx::query("PRAGMA secure_delete = ON").execute(&mut *conn).await?;
    let deleted = async {
        let a = sqlx::query("DELETE FROM outside_inbox WHERE at < ?").bind(before).execute(&mut *conn).await?;
        sqlx::query("DELETE FROM outside_waiting WHERE id IN (SELECT id FROM outside_sent WHERE at < ?)")
            .bind(before)
            .execute(&mut *conn)
            .await?;
        let b = sqlx::query("DELETE FROM outside_sent WHERE at < ?").bind(before).execute(&mut *conn).await?;
        anyhow::Ok(a.rows_affected() + b.rows_affected())
    }
    .await;
    sqlx::query("PRAGMA secure_delete = OFF").execute(&mut *conn).await?;
    let deleted = deleted?;
    if deleted > 0 {
        sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)").execute(&mut *conn).await?;
    }
    LAST_PRUNE.store(now_ms(), Ordering::Relaxed);
    Ok(deleted)
}

/// What `/healthz` reports degraded: answers to outside agents haven't been pruned for three hours, so some may be kept
/// past [`KEEP_DAYS`] days.
pub fn problems() -> Vec<String> {
    prune_problem(LAST_PRUNE.load(Ordering::Relaxed), WATCHED_FROM.load(Ordering::Relaxed), now_ms())
}

fn prune_problem(last: i64, started: i64, now: i64) -> Vec<String> {
    let late = 3 * 3600 * 1000 + 10 * 60 * 1000;
    let since = if last == 0 { started } else { last };
    if since == 0 || now - since <= late {
        return vec![];
    }
    vec![format!(
        "answers to outside agents haven't been pruned for {} min: some may be kept longer than {KEEP_DAYS} days",
        (now - since) / 60_000
    )]
}

#[cfg(test)]
#[path = "outside_inbox_tests.rs"]
mod tests;
