//! What a person's device has said, remembered by the ID the device gave each message.
//!
//! A phone on a bad connection can't tell a request that never arrived from an answer that never came back, so it
//! sends again. With a `messageId`, the second request finds the first: it gets the first's answer (waiting for it
//! when the first is still on its way), or is told the outcome isn't known, and nothing is typed twice. IDs are one
//! person's (any of their devices) and kept a week.
//!
//! A message's states: `sending` (on its way), `sent` (with the node's answer), `unknown` (no answer came: never sent
//! again), `left` (typed into the input box and not submitted: the next try of the same ID lets the node finish it,
//! `act.rs` `say_into`), `sending_left` (that next try, on its way), `gone` (it was left too long, or isn't in the box
//! any more: the person decides) and `withdrawn` (the person gave it up). A refusal that left nothing typed frees the
//! ID, except for a message that was left: that one stays `left` (its text is still in the box).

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
        "INSERT OR IGNORE INTO device_sends (tenant, person, message_id, target, state, created_at, started_at)
         VALUES (?, ?, ?, ?, 'sending', ?, ?)",
    )
    .bind(tenant)
    .bind(person)
    .bind(id)
    .bind(target)
    .bind(now)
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
                "UPDATE device_sends SET state = 'sending_left', started_at = ? WHERE tenant = ? AND person = ? AND
                 message_id = ? AND state = 'left'",
            )
            .bind(now_ms())
            .bind(tenant)
            .bind(person)
            .bind(id)
            .execute(db)
            .await?
            .rows_affected()
                > 0;
            if took { Begin::Send } else { Box::pin(begin(db, tenant, person, id, target)).await? }
        }
        ("gone" | "withdrawn" | "in_box", _) => Begin::Gone(state),
        // Still on its way (a repeat that crossed the first): its outcome, once it has one.
        ("sending" | "sending_left", _) => match wait_in_flight(db, tenant, person, id).await? {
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
            "SELECT state, COALESCE(started_at, created_at) FROM device_sends WHERE tenant = ? AND person = ? AND
             message_id = ?",
        )
        .bind(tenant)
        .bind(person)
        .bind(id)
        .fetch_optional(db)
        .await?;
        let Some(row) = row else { return Ok(true) };
        if !matches!(row.get::<String, _>(0).as_str(), "sending" | "sending_left") {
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
    let row = sqlx::query(
        "SELECT target, state, COALESCE(started_at, created_at) FROM device_sends WHERE tenant = ? AND person = ? AND
         message_id = ?",
    )
    .bind(tenant)
    .bind(person)
    .bind(id)
    .fetch_optional(db)
    .await?;
    // A try on its way for longer than any try takes (the control plane restarted under it) reads as unknown.
    Ok(row.map(|r| {
        let state: String = r.get(1);
        let stale =
            matches!(state.as_str(), "sending" | "sending_left") && now_ms() - r.get::<i64, _>(2) > IN_FLIGHT_WAIT_MS;
        (r.get(0), if stale { "unknown".to_string() } else { state })
    }))
}

/// Give back a claim that was never sent (a condition failed before asking the node): a new message's ID is freed, a
/// retry of one left in the box is `left` again.
pub async fn unclaim(db: &Db, tenant: &str, person: &str, id: &str) -> anyhow::Result<()> {
    set_state_from(db, tenant, person, id, "sending_left", "left").await?;
    release(db, tenant, person, id).await
}

async fn set_state_from(db: &Db, tenant: &str, person: &str, id: &str, from: &str, to: &str) -> anyhow::Result<()> {
    sqlx::query("UPDATE device_sends SET state = ? WHERE tenant = ? AND person = ? AND message_id = ? AND state = ?")
        .bind(to)
        .bind(tenant)
        .bind(person)
        .bind(id)
        .bind(from)
        .execute(db)
        .await?;
    Ok(())
}

/// Set a message's state (`withdrawn`), remembering it if it wasn't, so the ID is never sent again; never over one
/// that was delivered or is on its way. True when it was set.
pub async fn mark(db: &Db, tenant: &str, person: &str, id: &str, target: &str, to: &str) -> anyhow::Result<bool> {
    let r = sqlx::query(
        "INSERT INTO device_sends (tenant, person, message_id, target, state, created_at) VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT (tenant, person, message_id) DO UPDATE SET state = excluded.state
         WHERE device_sends.state NOT IN ('sent', 'sending', 'sending_left')",
    )
    .bind(tenant)
    .bind(person)
    .bind(id)
    .bind(target)
    .bind(to)
    .bind(now_ms())
    .execute(db)
    .await?;
    Ok(r.rows_affected() > 0)
}

/// Whether message `id` was delivered into a working session's queue (its say answered `queued`), so a withdraw may
/// still take it back out.
pub async fn was_queued(db: &Db, tenant: &str, person: &str, id: &str) -> anyhow::Result<bool> {
    let row = sqlx::query(
        "SELECT result FROM device_sends WHERE tenant = ? AND person = ? AND message_id = ? AND state = 'sent'",
    )
    .bind(tenant)
    .bind(person)
    .bind(id)
    .fetch_optional(db)
    .await?;
    let result: Option<String> = row.and_then(|r| r.get(0));
    Ok(result.and_then(|r| serde_json::from_str::<serde_json::Value>(&r).ok()).is_some_and(|v| v["done"] == "queued"))
}

/// A queued message's new state (`withdrawn` once the node took it back out of the queue, `left`, `unknown`), only
/// from `sent`.
pub async fn mark_from_sent(db: &Db, tenant: &str, person: &str, id: &str, to: &str) -> anyhow::Result<()> {
    set_state_from(db, tenant, person, id, "sent", to).await
}

/// What an edit of a queued message did with the person's messages, from the node's answer or refusal data: `others`
/// were handed back (`withdrawn`: never sent under their ID again), `left` were typed back and left in the box
/// (`left`: a withdraw or a retry finds them), `unknown` had Enter pressed with no answer, and `inBox` came out of the
/// queue into the input box and stayed there (`in_box`: not sent again; they're the terminal's to send or clear).
pub async fn mark_handed(db: &Db, tenant: &str, person: &str, d: &serde_json::Value) -> anyhow::Result<()> {
    for (key, to) in [("others", "withdrawn"), ("left", "left"), ("unknown", "unknown"), ("inBox", "in_box")] {
        for h in d[key].as_array().into_iter().flatten() {
            if let Some(id) = h["messageId"].as_str().filter(|id| valid_id(id)) {
                mark_from_sent(db, tenant, person, id, to).await?;
            }
        }
    }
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

/// Free an ID whose try took its text back out: nothing of it is left anywhere, so it may go again.
async fn release_any(db: &Db, tenant: &str, person: &str, id: &str) -> anyhow::Result<()> {
    sqlx::query(
        "DELETE FROM device_sends WHERE tenant = ? AND person = ? AND message_id = ? AND state IN ('sending', 'sending_left')",
    )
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
            // Earlier messages left in the box that the node sent first: delivered now.
            let done = serde_json::to_value(done)?;
            for earlier in done["sentFirst"].as_array().into_iter().flatten().filter_map(|v| v.as_str()) {
                if valid_id(earlier) {
                    sent_from_box(db, tenant, person, earlier).await?;
                }
            }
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
                // Nothing typed by this try of a message that was left: its text is still in the box, so it stays
                // left (a later try or a withdraw finds it).
                None if d["typed"].as_str() == Some("none") => {
                    set_state_from(db, tenant, person, id, "sending_left", "left").await?;
                    release(db, tenant, person, id).await?
                }
                None => release_any(db, tenant, person, id).await?,
                Some(state) => set_state(db, tenant, person, id, state).await?,
            }
        }
        Err(e) if nothing_typed(e) => {
            set_state_from(db, tenant, person, id, "sending_left", "left").await?;
            release(db, tenant, person, id).await?
        }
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

/// A message that was left in the input box went in from there (a Send anyway, or a later message that sent it
/// first): `sent`, with that as its answer, so a repeat of it gets the answer and isn't typed again.
pub async fn sent_from_box(db: &Db, tenant: &str, person: &str, id: &str) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE device_sends SET state = 'sent', result = ? WHERE tenant = ? AND person = ? AND message_id = ? AND
         state IN ('left', 'sending_left', 'unknown')",
    )
    .bind(serde_json::json!({"done": "sent_from_box"}).to_string())
    .bind(tenant)
    .bind(person)
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

/// When the try of message `id` was sent (milliseconds), if its outcome is unknown: `unknown`, or `sending` for longer
/// than any try takes (the control plane restarted under it).
pub async fn unknown_since(db: &Db, tenant: &str, person: &str, id: &str) -> anyhow::Result<Option<i64>> {
    let row = sqlx::query(
        "SELECT COALESCE(started_at, created_at) FROM device_sends WHERE tenant = ? AND person = ? AND message_id = ?
         AND (state = 'unknown' OR (state IN ('sending', 'sending_left') AND COALESCE(started_at, created_at) < ?))",
    )
    .bind(tenant)
    .bind(person)
    .bind(id)
    .bind(now_ms() - IN_FLIGHT_WAIT_MS)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|r| r.get(0)))
}

/// Every message to a session on `node` whose outcome is unknown, as (person, message ID, when its try was sent).
pub async fn unknown_on(db: &Db, tenant: &str, node: &str) -> anyhow::Result<Vec<(String, String, i64)>> {
    let at = format!("@{node}");
    let rows = sqlx::query(
        "SELECT person, message_id, COALESCE(started_at, created_at) FROM device_sends WHERE tenant = ?
         AND length(target) > length(?) AND substr(target, length(target) - length(?) + 1) = ?
         AND (state = 'unknown' OR (state IN ('sending', 'sending_left') AND COALESCE(started_at, created_at) < ?))",
    )
    .bind(tenant)
    .bind(&at)
    .bind(&at)
    .bind(&at)
    .bind(now_ms() - IN_FLIGHT_WAIT_MS)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|r| (r.get(0), r.get(1), r.get(2))).collect())
}

/// Settle a message whose outcome was unknown with what its node says became of it (sc-10593): `done` is recorded as
/// the answer or refusal the say ended with ([`finish`]), `none` (the node never got it) frees the ID so it can go
/// again. `pending` and `unknown` leave it. True when its state changed.
pub async fn settle(
    db: &Db,
    tenant: &str,
    person: &str,
    id: &str,
    told: &fleetlayer_protocol::link::SayOutcome,
) -> anyhow::Result<bool> {
    if unknown_since(db, tenant, person, id).await?.is_none() {
        return Ok(false);
    }
    let outcome = match (told.state.as_str(), &told.acted, &told.error) {
        ("none", _, _) => {
            let freed = sqlx::query(
                "DELETE FROM device_sends WHERE tenant = ? AND person = ? AND message_id = ?
                 AND state IN ('unknown', 'sending', 'sending_left')",
            )
            .bind(tenant)
            .bind(person)
            .bind(id)
            .execute(db)
            .await?;
            return Ok(freed.rows_affected() > 0);
        }
        ("done", Some(acted), _) => Ok(serde_json::to_value(acted)?),
        ("done", None, Some(e)) => Err(e.clone()),
        _ => return Ok(false),
    };
    // On its way again, as when the answer came: `finish` frees, settles or keeps it from there.
    set_state_from(db, tenant, person, id, "unknown", "sending").await?;
    finish(db, tenant, person, id, &outcome).await?;
    Ok(unknown_since(db, tenant, person, id).await?.is_none())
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
        // Left, then sent first by a later message (its answer's sentFirst): sent, never typed again.
        assert_eq!(begin(&db, t, "p1", "message-31", "api@laptop").await.unwrap(), Begin::Send);
        finish::<()>(&db, t, "p1", "message-31", &Err(left("typing"))).await.unwrap();
        assert_eq!(begin(&db, t, "p1", "message-32", "api@laptop").await.unwrap(), Begin::Send);
        finish(&db, t, "p1", "message-32", &Ok(json!({"done": "said", "sentFirst": ["message-31"]}))).await.unwrap();
        assert_eq!(state(&db, t, "p1", "message-31").await.unwrap().unwrap().1, "sent");
        assert!(matches!(begin(&db, t, "p1", "message-31", "api@laptop").await.unwrap(), Begin::Sent(_)));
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
        // A retry of a left message refused with nothing typed (a prompt): still left, so a withdraw finds it.
        assert_eq!(begin(&db, t, "p1", "message-7", "api@laptop").await.unwrap(), Begin::Send);
        finish::<()>(&db, t, "p1", "message-7", &Err(left("prompt"))).await.unwrap();
        assert_eq!(begin(&db, t, "p1", "message-7", "api@laptop").await.unwrap(), Begin::Send);
        assert_eq!(state(&db, t, "p1", "message-7").await.unwrap().unwrap().1, "sending_left");
        let mut none = RpcError::new(code::BUSY, "a prompt");
        none.data = Some(json!({"typed": "none", "reason": "prompt"}));
        finish::<()>(&db, t, "p1", "message-7", &Err(none)).await.unwrap();
        assert_eq!(state(&db, t, "p1", "message-7").await.unwrap().unwrap().1, "left");
        // A repeat crossing that retry, long after the first try, waits for the retry (timed from its start).
        sqlx::query("UPDATE device_sends SET created_at = created_at - 100000").execute(&db).await.unwrap();
        assert_eq!(begin(&db, t, "p1", "message-7", "api@laptop").await.unwrap(), Begin::Send);
        let db2 = db.clone();
        let waiter = tokio::spawn(async move { begin(&db2, t, "p1", "message-7", "api@laptop").await.unwrap() });
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        finish(&db, t, "p1", "message-7", &Ok(json!({"done": "said"}))).await.unwrap();
        assert!(matches!(waiter.await.unwrap(), Begin::Sent(_)), "the repeat got the retry's answer");
        // Only a message that went into a queue can still be taken back out.
        assert!(!was_queued(&db, t, "p1", "message-7").await.unwrap());
        assert_eq!(begin(&db, t, "p1", "message-8", "api@laptop").await.unwrap(), Begin::Send);
        finish(&db, t, "p1", "message-8", &Ok(json!({"node": "laptop", "done": "queued"}))).await.unwrap();
        assert!(was_queued(&db, t, "p1", "message-8").await.unwrap());
        mark_from_sent(&db, t, "p1", "message-8", "withdrawn").await.unwrap();
        assert_eq!(begin(&db, t, "p1", "message-8", "api@laptop").await.unwrap(), Begin::Gone("withdrawn".into()));
        assert!(!was_queued(&db, t, "p1", "message-8").await.unwrap(), "taken out once");
        // The others an edit handed back, left in the box or left unknown.
        for (id, _) in [("message-9", 0), ("message-10", 0), ("message-11", 0)] {
            assert_eq!(begin(&db, t, "p1", id, "api@laptop").await.unwrap(), Begin::Send);
            finish(&db, t, "p1", id, &Ok(json!({"done": "queued"}))).await.unwrap();
        }
        assert_eq!(begin(&db, t, "p1", "message-12", "api@laptop").await.unwrap(), Begin::Send);
        finish(&db, t, "p1", "message-12", &Ok(json!({"done": "queued"}))).await.unwrap();
        let d = json!({"others": [{"messageId": "message-9", "text": "a"}], "left": [{"messageId": "message-10", "text": "b"}],
                       "unknown": [{"messageId": "message-11", "text": "c"}], "inBox": [{"messageId": "message-12", "text": "d"}]});
        mark_handed(&db, t, "p1", &d).await.unwrap();
        assert_eq!(state(&db, t, "p1", "message-9").await.unwrap().unwrap().1, "withdrawn");
        assert_eq!(state(&db, t, "p1", "message-10").await.unwrap().unwrap().1, "left");
        assert_eq!(state(&db, t, "p1", "message-11").await.unwrap().unwrap().1, "unknown");
        assert_eq!(state(&db, t, "p1", "message-12").await.unwrap().unwrap().1, "in_box");
        assert_eq!(begin(&db, t, "p1", "message-12", "api@laptop").await.unwrap(), Begin::Gone("in_box".into()));
        // A withdraw never turns a delivered message into a withdrawn one.
        assert!(!mark(&db, t, "p1", "message-7", "api@laptop", "withdrawn").await.unwrap());
        // Withdrawn by the person.
        mark(&db, t, "p1", "message-6", "api@laptop", "withdrawn").await.unwrap();
        assert_eq!(begin(&db, t, "p1", "message-6", "api@laptop").await.unwrap(), Begin::Gone("withdrawn".into()));

        // A week on, the IDs are forgotten.
        sqlx::query("UPDATE device_sends SET created_at = 0").execute(&db).await.unwrap();
        assert_eq!(begin(&db, t, "p1", "message-1", "api@laptop").await.unwrap(), Begin::Send);
    }
}
