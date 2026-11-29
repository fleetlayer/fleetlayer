//! What a person's device has said, remembered by the ID the device gave each message.
//!
//! A phone on a bad connection can't tell a request that never arrived from an answer that never came back, so it
//! sends again. With a `messageId`, the second request finds the first: it gets the first's answer, or is told the
//! outcome isn't known, and nothing is typed twice. IDs are one person's (any of their devices) and kept a week.

use fleetlayer_protocol::rpc::{RpcError, code};
use sqlx::Row;

use crate::db::{Db, now_ms};

/// How long a message ID is remembered.
const KEEP_MS: i64 = 7 * 24 * 3600 * 1000;

/// Whether `id` can be a message ID: 8 to 64 letters, digits, `-` or `_` (a UUID fits).
pub fn valid_id(id: &str) -> bool {
    (8..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// What to do with a message that carries an ID.
#[derive(Debug, PartialEq, Eq)]
pub enum Begin {
    /// Not seen before: send it, then call [`finish`].
    Send,
    /// Sent before: the answer it got then.
    Sent(serde_json::Value),
    /// Sent before with no outcome known (still on its way, or the node never answered): not sent again.
    Unknown,
    /// The ID was used for a message to another session.
    Other,
}

/// Claim `id` for a message from `person` to `target`.
pub async fn begin(db: &Db, tenant: &str, person: &str, id: &str, target: &str) -> anyhow::Result<Begin> {
    let now = now_ms();
    sqlx::query("DELETE FROM device_sends WHERE created_at < ?").bind(now - KEEP_MS).execute(db).await?;
    let claimed = sqlx::query(
        "INSERT OR IGNORE INTO device_sends (tenant, person, message_id, target, state, created_at)
         VALUES (?, ?, ?, ?, 'sending', ?)",
    )
    .bind(tenant)
    .bind(person)
    .bind(id)
    .bind(target)
    .bind(now)
    .execute(db)
    .await?
    .rows_affected()
        > 0;
    if claimed {
        return Ok(Begin::Send);
    }
    let row = sqlx::query(
        "SELECT target, state, result FROM device_sends WHERE tenant = ? AND person = ? AND message_id = ?",
    )
    .bind(tenant)
    .bind(person)
    .bind(id)
    .fetch_optional(db)
    .await?;
    // Removed between the two statements (a first try that was refused): this one may go.
    let Some(row) = row else { return Box::pin(begin(db, tenant, person, id, target)).await };
    if row.get::<String, _>(0) != target {
        return Ok(Begin::Other);
    }
    let result: Option<String> = row.get(2);
    Ok(match (row.get::<String, _>(1).as_str(), result.and_then(|r| serde_json::from_str(&r).ok())) {
        ("sent", Some(result)) => Begin::Sent(result),
        _ => Begin::Unknown,
    })
}

/// Give `id` back: nothing was sent (a condition failed before asking the node), so the same ID may be tried again.
pub async fn release(db: &Db, tenant: &str, person: &str, id: &str) -> anyhow::Result<()> {
    sqlx::query("DELETE FROM device_sends WHERE tenant = ? AND person = ? AND message_id = ? AND state = 'sending'")
        .bind(tenant)
        .bind(person)
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// Whether an error says for certain that nothing was typed, so the same message may be sent again.
pub fn nothing_typed(e: &RpcError) -> bool {
    matches!(
        e.code,
        code::INVALID_PARAMS
            | code::REFUSED
            | code::BUSY
            | code::NO_SUCH
            | code::RATE_LIMITED
            | code::NOT_HERE
            | code::UNKNOWN_SESSION
            | code::NO_CHANNEL
            | code::METHOD_NOT_FOUND
    )
}

/// Record how the send went. A refusal that typed nothing frees the ID; an answer is kept for a repeat; anything
/// else (a timeout, a link that dropped) leaves the outcome unknown, and the ID is never sent again.
pub async fn finish<T: serde::Serialize>(
    db: &Db,
    tenant: &str,
    person: &str,
    id: &str,
    outcome: &Result<T, RpcError>,
) -> anyhow::Result<()> {
    match outcome {
        Ok(done) => {
            sqlx::query(
                "UPDATE device_sends SET state = 'sent', result = ? WHERE tenant = ? AND person = ? AND message_id = ?",
            )
            .bind(serde_json::to_string(done)?)
            .bind(tenant)
            .bind(person)
            .bind(id)
            .execute(db)
            .await?;
        }
        Err(e) if nothing_typed(e) => release(db, tenant, person, id).await?,
        Err(_) => {
            sqlx::query("UPDATE device_sends SET state = 'unknown' WHERE tenant = ? AND person = ? AND message_id = ?")
                .bind(tenant)
                .bind(person)
                .bind(id)
                .execute(db)
                .await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[tokio::test]
    async fn a_message_id_is_sent_once() {
        let db = crate::db::open_memory().await.unwrap();
        let t = crate::db::DEFAULT_TENANT;
        assert!(valid_id("0b49e5b2-1c1e-4c3a-9f7e-2b8f1a6d9e10") && !valid_id("short") && !valid_id("has space!"));
        assert_eq!(begin(&db, t, "p1", "message-1", "api@laptop").await.unwrap(), Begin::Send);
        assert_eq!(begin(&db, t, "p1", "message-1", "api@laptop").await.unwrap(), Begin::Unknown, "still on its way");
        assert_eq!(begin(&db, t, "p2", "message-1", "api@laptop").await.unwrap(), Begin::Send, "IDs are one person's");
        finish(&db, t, "p1", "message-1", &Ok(json!({"done": "typed"}))).await.unwrap();
        assert_eq!(
            begin(&db, t, "p1", "message-1", "api@laptop").await.unwrap(),
            Begin::Sent(json!({"done": "typed"})),
            "a repeat gets the first answer"
        );
        assert_eq!(begin(&db, t, "p1", "message-1", "ci@laptop").await.unwrap(), Begin::Other);

        // Refused with nothing typed: the same ID may go again.
        assert_eq!(begin(&db, t, "p1", "message-2", "api@laptop").await.unwrap(), Begin::Send);
        finish::<()>(&db, t, "p1", "message-2", &Err(RpcError::new(code::BUSY, "working"))).await.unwrap();
        assert_eq!(begin(&db, t, "p1", "message-2", "api@laptop").await.unwrap(), Begin::Send);
        // No answer: never again.
        finish::<()>(&db, t, "p1", "message-2", &Err(RpcError::new(code::CLOSED, "the node went away"))).await.unwrap();
        assert_eq!(begin(&db, t, "p1", "message-2", "api@laptop").await.unwrap(), Begin::Unknown);

        // A week on, the IDs are forgotten.
        sqlx::query("UPDATE device_sends SET created_at = 0").execute(&db).await.unwrap();
        assert_eq!(begin(&db, t, "p1", "message-1", "api@laptop").await.unwrap(), Begin::Send);
    }
}
