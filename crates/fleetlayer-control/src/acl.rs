//! Helpers the access policy (`policy.rs`, `authz.rs`) and its neighbours share: `*` patterns over subjects
//! (`<tab>@<node>`, a sender with no session being `-@<node>`), and the message log that lets a session answer one
//! that wrote to it, whatever the rules say.

use sqlx::Row;

use crate::db::{Db, now_ms};

/// `*` matches any run of characters; everything else matches itself.
pub fn glob(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !text.starts_with(first) || text.len() < first.len() + last.len() || !text.ends_with(last) {
        return false;
    }
    let mut rest = &text[first.len()..text.len() - last.len()];
    for mid in &parts[1..parts.len() - 1] {
        match rest.find(mid) {
            Some(i) => rest = &rest[i + mid.len()..],
            None => return false,
        }
    }
    true
}

/// How long a session may answer a session that messaged it, whatever the rules say.
pub const REPLY_WINDOW_MS: i64 = 24 * 3600 * 1000;

/// Record that `from` messaged `to`.
pub async fn log_message(db: &Db, tenant: &str, from: &str, to: &str) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO message_log (tenant, from_subject, to_subject, at) VALUES (?, ?, ?, ?)
         ON CONFLICT (tenant, from_subject, to_subject) DO UPDATE SET at = excluded.at",
    )
    .bind(tenant)
    .bind(from)
    .bind(to)
    .bind(now_ms())
    .execute(db)
    .await?;
    Ok(())
}

/// Whether `from` is answering: `to` messaged `from` within the reply window. Subjects are compared as the sender
/// was recorded (`<name>@<node>`), so a session addressed by its tab replies to the tab that wrote.
pub async fn replying(db: &Db, tenant: &str, from: &str, to: &str) -> anyhow::Result<bool> {
    let row = sqlx::query("SELECT at FROM message_log WHERE tenant = ? AND from_subject = ? AND to_subject = ?")
        .bind(tenant)
        .bind(to)
        .bind(from)
        .fetch_optional(db)
        .await?;
    Ok(row.is_some_and(|r| now_ms() - r.get::<i64, _>(0) < REPLY_WINDOW_MS))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs_match_runs_of_characters() {
        assert!(glob("*@agents-triage", "quietdeck triage@agents-triage"));
        assert!(glob("sre@*", "sre@server"));
        assert!(glob("*", "anything@x"));
        assert!(glob("a*b*c@n", "aXbYc@n"));
        assert!(!glob("a*b*c@n", "aXcYb@n"));
        assert!(glob("ci@laptop", "ci@laptop"));
        assert!(!glob("ci@laptop", "ci@laptop2"));
        assert!(!glob("*@agents", "x@agents-triage"));
    }

    #[tokio::test]
    async fn a_session_may_answer_one_that_wrote_to_it() {
        let db = crate::db::open_memory().await.unwrap();
        let t = crate::db::DEFAULT_TENANT;
        assert!(!replying(&db, t, "c@x", "b@y").await.unwrap());
        log_message(&db, t, "b@y", "c@x").await.unwrap();
        assert!(replying(&db, t, "c@x", "b@y").await.unwrap());
        assert!(!replying(&db, t, "c@x", "d@y").await.unwrap());
    }
}
