//! What a person's device has said, remembered by the ID the device gave each message.
//!
//! A phone on a bad connection can't tell a request that never arrived from an answer that never came back, so it
//! sends again. With a `messageId`, the second request finds the first: it gets the first's answer (waiting for it
//! when the first is still on its way), or is told the outcome isn't known, and nothing is typed twice. IDs are one
//! person's (any of their devices) and kept a week.
//!
//! A message's states: `sending` (on its way), `sent` (with the node's answer), `unknown` (no answer came: never sent
//! again), `left` (typed into the input box and not submitted: the next try of the same ID lets the node finish it,
//! `act.rs` `say_into`), `gone` (it was left too long, or isn't in the box any more: the person decides) and
//! `withdrawn` (the person gave it up). A refusal that left nothing typed frees the ID.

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
    /// It was left in the input box and is gone now, or the person withdrew it (`gone`, `withdrawn`): not sent again.
    Gone(String),
}

/// How long a repeat waits for a first try that's still on its way (the node gives up on an act within 25 s).
const IN_FLIGHT_WAIT_MS: i64 = 40_000;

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
    let state: String = row.get(1);
    Ok(match (state.as_str(), result.and_then(|r| serde_json::from_str(&r).ok())) {
        ("sent", Some(result)) => Begin::Sent(result),
        // Typed and left: this try may finish it (the node presses Enter only on its own text, while it's fresh).
        ("left", _) => {
            let took = sqlx::query(
                "UPDATE device_sends SET state = 'sending' WHERE tenant = ? AND person = ? AND message_id = ? AND state = 'left'",
            )
            .bind(tenant)
            .bind(person)
            .bind(id)
            .execute(db)
            .await?
            .rows_affected()
                > 0;
            if took { Begin::Send } else { Box::pin(begin(db, tenant, person, id, target)).await? }
        }
        ("gone" | "withdrawn", _) => Begin::Gone(state),
        // Still on its way (a repeat that crossed the first): its outcome, once it has one.
        ("sending", _) => match wait_in_flight(db, tenant, person, id).await? {
            true => Box::pin(begin(db, tenant, person, id, target)).await?,
            false => Begin::Unknown,
        },
        _ => Begin::Unknown,
    })
}

/// Wait for a message that's `sending` to get another state, at most [`IN_FLIGHT_WAIT_MS`] after it began. True when
/// it did (or it's gone: a refusal freed it).
async fn wait_in_flight(db: &Db, tenant: &str, person: &str, id: &str) -> anyhow::Result<bool> {
    loop {
        let row = sqlx::query(
            "SELECT state, created_at FROM device_sends WHERE tenant = ? AND person = ? AND message_id = ?",
        )
        .bind(tenant)
        .bind(person)
        .bind(id)
        .fetch_optional(db)
        .await?;
        let Some(row) = row else { return Ok(true) };
        if row.get::<String, _>(0) != "sending" {
            return Ok(true);
        }
        if now_ms() - row.get::<i64, _>(1) > IN_FLIGHT_WAIT_MS {
            return Ok(false);
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
}

/// A message's target and state, if it's remembered.
pub async fn state(db: &Db, tenant: &str, person: &str, id: &str) -> anyhow::Result<Option<(String, String)>> {
    let row = sqlx::query("SELECT target, state FROM device_sends WHERE tenant = ? AND person = ? AND message_id = ?")
        .bind(tenant)
        .bind(person)
        .bind(id)
        .fetch_optional(db)
        .await?;
    Ok(row.map(|r| (r.get(0), r.get(1))))
}

/// Set a message's state (`withdrawn`), remembering it if it wasn't, so the ID is never sent again.
pub async fn mark(db: &Db, tenant: &str, person: &str, id: &str, target: &str, to: &str) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO device_sends (tenant, person, message_id, target, state, created_at) VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT (tenant, person, message_id) DO UPDATE SET state = excluded.state",
    )
    .bind(tenant)
    .bind(person)
    .bind(id)
    .bind(target)
    .bind(to)
    .bind(now_ms())
    .execute(db)
    .await?;
    Ok(())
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

/// Record how the send went. An answer is kept for a repeat. A refusal says how far it got (`data.typed`, from the
/// node): nothing typed or taken back frees the ID, text left in the box makes it `left` (the next try may finish
/// it), and a message that waited too long is `gone`. Anything else (a timeout, a link that dropped, Enter sent with
/// no answer) leaves the outcome unknown, and the ID is never sent again.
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
        Err(e) if e.data.as_ref().is_some_and(|d| d.get("typed").is_some()) => {
            let d = e.data.as_ref().expect("checked");
            let state = match (d["typed"].as_str(), d["reason"].as_str()) {
                (_, Some("left_gone")) => Some("gone"),
                (Some("left"), _) => Some("left"),
                (Some("none" | "taken_back"), _) => None,
                _ => Some("unknown"),
            };
            match state {
                None => release(db, tenant, person, id).await?,
                Some(state) => set_state(db, tenant, person, id, state).await?,
            }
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

async fn set_state(db: &Db, tenant: &str, person: &str, id: &str, state: &str) -> anyhow::Result<()> {
    sqlx::query("UPDATE device_sends SET state = ? WHERE tenant = ? AND person = ? AND message_id = ?")
        .bind(state)
        .bind(tenant)
        .bind(person)
        .bind(id)
        .execute(db)
        .await?;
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

        // Typed and left in the box: the next try may finish it; then it was sent.
        let left = |reason: &str| {
            let mut e = RpcError::new(code::BUSY, "a prompt showed");
            e.data = Some(json!({"typed": "left", "reason": reason}));
            e
        };
        assert_eq!(begin(&db, t, "p1", "message-3", "api@laptop").await.unwrap(), Begin::Send);
        finish::<()>(&db, t, "p1", "message-3", &Err(left("prompt"))).await.unwrap();
        assert_eq!(state(&db, t, "p1", "message-3").await.unwrap().unwrap().1, "left");
        assert_eq!(begin(&db, t, "p1", "message-3", "api@laptop").await.unwrap(), Begin::Send);
        finish(&db, t, "p1", "message-3", &Ok(json!({"done": "said"}))).await.unwrap();
        assert!(matches!(begin(&db, t, "p1", "message-3", "api@laptop").await.unwrap(), Begin::Sent(_)));
        // Left too long and taken back: gone, the person decides.
        assert_eq!(begin(&db, t, "p1", "message-4", "api@laptop").await.unwrap(), Begin::Send);
        let mut gone = RpcError::new(code::BUSY, "waited too long");
        gone.data = Some(json!({"typed": "taken_back", "reason": "left_gone"}));
        finish::<()>(&db, t, "p1", "message-4", &Err(gone)).await.unwrap();
        assert_eq!(begin(&db, t, "p1", "message-4", "api@laptop").await.unwrap(), Begin::Gone("gone".into()));
        // Taken back for another reason: free to go again.
        assert_eq!(begin(&db, t, "p1", "message-5", "api@laptop").await.unwrap(), Begin::Send);
        let mut back = RpcError::new(code::BUSY, "the screen changed");
        back.data = Some(json!({"typed": "taken_back", "reason": "screen_changed"}));
        finish::<()>(&db, t, "p1", "message-5", &Err(back)).await.unwrap();
        assert_eq!(begin(&db, t, "p1", "message-5", "api@laptop").await.unwrap(), Begin::Send);
        // Enter sent with no answer: never again.
        let mut sent = RpcError::new(code::REFUSED, "herdr failed");
        sent.data = Some(json!({"typed": "unknown"}));
        finish::<()>(&db, t, "p1", "message-5", &Err(sent)).await.unwrap();
        assert_eq!(begin(&db, t, "p1", "message-5", "api@laptop").await.unwrap(), Begin::Unknown);
        // Withdrawn by the person.
        mark(&db, t, "p1", "message-6", "api@laptop", "withdrawn").await.unwrap();
        assert_eq!(begin(&db, t, "p1", "message-6", "api@laptop").await.unwrap(), Begin::Gone("withdrawn".into()));

        // A week on, the IDs are forgotten.
        sqlx::query("UPDATE device_sends SET created_at = 0").execute(&db).await.unwrap();
        assert_eq!(begin(&db, t, "p1", "message-1", "api@laptop").await.unwrap(), Begin::Send);
    }
}
