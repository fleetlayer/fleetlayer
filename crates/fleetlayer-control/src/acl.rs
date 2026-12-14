//! Helpers the access policy (`policy.rs`, `authz.rs`) and its neighbours share: `*` patterns over subjects
//! (`<tab>@<node>`, a sender with no session being `-@<node>`), and the message log that lets a session answer one
//! that wrote to it, whatever the rules say.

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
pub const REPLY_WINDOW_MS: i64 = fleetlayer_protocol::session_rules::REPLY_WINDOW_MS;

/// Record that `from` messaged `to`, each by its session ID when it is a session the plane knows
/// ([`crate::db::session_subject`]), with the names it was written under beside them.
pub async fn log_message(db: &Db, tenant: &str, from: &str, to: &str) -> anyhow::Result<()> {
    let from_id = crate::db::session_subject(db, tenant, from).await;
    let to_id = crate::db::session_subject(db, tenant, to).await;
    sqlx::query(
        "INSERT INTO message_log (tenant, from_subject, to_subject, at, from_label, to_label) VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT (tenant, from_subject, to_subject) DO UPDATE SET at = excluded.at,
         from_label = excluded.from_label, to_label = excluded.to_label",
    )
    .bind(tenant)
    .bind(from_id.as_deref().unwrap_or(from))
    .bind(to_id.as_deref().unwrap_or(to))
    .bind(now_ms())
    .bind(from)
    .bind(to)
    .execute(db)
    .await?;
    Ok(())
}

/// Whether `from` is answering: `to` messaged `from` within the reply window. Both are compared by session ID where
/// they are sessions, so a reply reaches the session that wrote whichever of its names it's addressed by, and a session
/// that later takes the writer's tab name isn't answered under it.
///
/// A message written to a session before the plane knew it (a start's first prompt, before its node lists the new
/// session) was kept under the name it was sent to, so that name is matched too.
pub async fn replying(db: &Db, tenant: &str, from: &str, to: &str) -> anyhow::Result<bool> {
    // An outside agent is answered only by its message's ID (`crate::outside_agents::answer`, sc-12802), never by
    // the window: one message from it mustn't open a day of writing to it.
    if crate::outside_agents::in_tenant(db, tenant, to).await?.is_some() {
        return Ok(false);
    }
    let from_id = crate::db::session_subject(db, tenant, from).await;
    let to_id = crate::db::session_subject(db, tenant, to).await;
    let at: Option<i64> = sqlx::query_scalar(
        "SELECT MAX(at) FROM message_log WHERE tenant = ? AND from_subject IN (?, ?) AND to_subject IN (?, ?)",
    )
    .bind(tenant)
    .bind(to_id.as_deref().unwrap_or(to))
    .bind(to)
    .bind(from_id.as_deref().unwrap_or(from))
    .bind(from)
    .fetch_one(db)
    .await?;
    Ok(at.is_some_and(|at| now_ms() - at < REPLY_WINDOW_MS))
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

    #[tokio::test]
    async fn replies_follow_the_session_not_its_tab() {
        let db = crate::db::open_memory().await.unwrap();
        let t = crate::db::DEFAULT_TENANT;
        let put = |id: &'static str, tab: &'static str| {
            let db = db.clone();
            async move {
                let s = serde_json::json!({"sessionId": id, "meta": {"tab": tab}});
                crate::db::upsert_session(&db, t, "y", &s).await.unwrap();
            }
        };
        put("s1", "review").await;
        log_message(&db, t, "review@y", "c@x").await.unwrap();
        // Stored by ID, with the name it was written under for `acl suggest`.
        let (from, label): (String, String) =
            sqlx::query_as("SELECT from_subject, from_label FROM message_log").fetch_one(&db).await.unwrap();
        assert_eq!((from.as_str(), label.as_str()), ("s1@y", "review@y"));
        // The session renamed: still answered, by its new tab or its ID.
        put("s1", "review-2").await;
        assert!(replying(&db, t, "c@x", "review-2@y").await.unwrap());
        assert!(replying(&db, t, "c@x", "s1@y").await.unwrap());
        // Another session that takes the old tab isn't the one that wrote.
        put("s2", "review").await;
        assert!(!replying(&db, t, "c@x", "review@y").await.unwrap());
    }
}
