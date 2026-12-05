//! Finding a session anywhere in the fleet, ended ones too (sc-8854): `fleetlayer find <text>`, and the `fleet` MCP
//! tool's `find`. Nothing new is stored for it. Every tab name a session has gone by, with its folder, is kept for a
//! year after it was last seen (`session_names`), and summaries are searchable by their words (`summaries_fts`); the
//! live sessions table says which are still running. Each result is one flat record, filtered by what the asking
//! session may see, as the fleet view is.

use serde_json::{Value, json};
use sqlx::Row;

use crate::App;

/// The most results one search answers.
pub const MAX: usize = 50;

/// Sessions whose tab, folder or summaries match `text` (case-insensitive words, each matched as a prefix in
/// summaries and as a substring in tabs and folders), newest first: `{sessionId, node, tab, cwd, status,
/// lastActiveAt, running, summary}`, every one: the caller keeps those the asker may see ([`visible`]).
pub async fn find(app: &App, tenant: &str, text: &str) -> anyhow::Result<Vec<Value>> {
    let db = &app.db;
    let words: Vec<String> = text.split_whitespace().map(str::to_lowercase).filter(|w| !w.is_empty()).collect();
    if words.is_empty() {
        return Ok(vec![]);
    }
    // (node, session) → (tab, cwd, last seen), the newest name of each.
    let mut found: std::collections::BTreeMap<(String, String), (String, Option<String>, i64)> = Default::default();
    let rows = sqlx::query(
        "SELECT node, session_id, tab, cwd, seen_at FROM session_names WHERE tenant = ? ORDER BY seen_at DESC LIMIT 5000",
    )
    .bind(tenant)
    .fetch_all(db)
    .await?;
    for r in &rows {
        let (node, id, tab, cwd, seen): (String, String, String, Option<String>, i64) =
            (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4));
        let hay = format!("{} {} {}", tab, cwd.as_deref().unwrap_or(""), id).to_lowercase();
        if words.iter().all(|w| hay.contains(w.as_str())) {
            found.entry((node, id)).or_insert((tab, cwd, seen));
        }
    }
    // Summaries by their words: a session found there gets its newest name from session_names, or the summary's own.
    let mut sentences: std::collections::HashMap<String, String> = Default::default();
    for s in crate::summaries::search(db, tenant, text, 200).await? {
        let (node, id) = (
            s["node"].as_str().unwrap_or_default().to_string(),
            s["sessionId"].as_str().unwrap_or_default().to_string(),
        );
        if id.is_empty() {
            continue;
        }
        sentences.entry(id.clone()).or_insert_with(|| s["sentence"].as_str().unwrap_or_default().to_string());
        if found.contains_key(&(node.clone(), id.clone())) {
            continue;
        }
        let named = crate::db::recorded_tabs(db, tenant, &node, &id).await.unwrap_or_default();
        let tab = named.first().cloned().or_else(|| s["tab"].as_str().map(str::to_string)).unwrap_or_default();
        let at = s["activityTo"].as_i64().unwrap_or(0);
        found.insert((node, id), (tab, s["dir"].as_str().map(str::to_string), at));
    }
    // Which are running now, and their status, from the live table.
    let live: std::collections::HashMap<(String, String), Value> =
        sqlx::query("SELECT node, session_id, data FROM sessions WHERE tenant = ?")
            .bind(tenant)
            .fetch_all(db)
            .await?
            .iter()
            .filter_map(|r| {
                let data: String = r.get(2);
                Some(((r.get(0), r.get(1)), serde_json::from_str(&data).ok()?))
            })
            .collect();
    let mut out = vec![];
    for ((node, id), (tab, cwd, seen)) in found {
        let activity: Option<i64> =
            sqlx::query_scalar("SELECT last_activity FROM session_activity WHERE tenant = ? AND session_id = ?")
                .bind(tenant)
                .bind(&id)
                .fetch_optional(db)
                .await?;
        let s = live.get(&(node.clone(), id.clone()));
        let running = s.is_some_and(|s| s["ended"].is_null() && s["meta"]["running"].as_bool() != Some(false));
        let status = if running {
            s.and_then(|s| s["meta"]["status"].as_str()).unwrap_or("unknown").to_string()
        } else {
            "ended".into()
        };
        let cwd = cwd.or_else(|| s.and_then(|s| s["cwd"].as_str().map(str::to_string)));
        out.push(json!({
            "sessionId": id, "node": node, "tab": (!tab.is_empty()).then_some(tab), "cwd": cwd, "status": status,
            "lastActiveAt": jiff::Timestamp::from_millisecond(activity.unwrap_or(0).max(seen)).ok().map(|t| t.to_string()),
            "running": running, "summary": sentences.get(&id),
        }));
    }
    out.sort_by(|a, b| b["lastActiveAt"].as_str().cmp(&a["lastActiveAt"].as_str()));
    Ok(out)
}

/// The name a policy knows a found session by: `<tab or ID>@<node>`.
pub fn target(r: &Value) -> String {
    let id = r["sessionId"].as_str().unwrap_or_default();
    format!("{}@{}", r["tab"].as_str().unwrap_or(id), r["node"].as_str().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_session_is_found_by_its_tab_folder_or_summary_ended_or_not_and_only_where_it_may_be_seen() {
        let app = crate::App {
            db: crate::db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: Default::default(),
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        };
        let db = &app.db;
        let session = |id: &str, tab: &str, cwd: &str, ended: bool| {
            json!({"sessionId": id, "cwd": cwd, "ended": if ended { json!({"at": "2026-12-01T10:00:00Z"}) } else { Value::Null },
                   "meta": {"tab": tab, "status": "idle", "running": !ended}})
        };
        crate::db::upsert_session(
            db,
            "default",
            "agents",
            &session("s-open", "docspring open source", "/home/n/code/os", false),
        )
        .await
        .unwrap();
        crate::db::upsert_session(
            db,
            "default",
            "laptop",
            &session("s-gone", "docspring infra", "/Users/n/code/infra", true),
        )
        .await
        .unwrap();
        // Ended and forgotten by its node: still found by its name.
        crate::db::upsert_session(
            db,
            "default",
            "agents",
            &session("s-old", "billing fixes", "/home/n/code/billing", false),
        )
        .await
        .unwrap();
        crate::db::remove_session(db, "default", "agents", "s-old").await.unwrap();
        let r = find(&app, "default", "DocSpring").await.unwrap();
        let ids: Vec<&str> = r.iter().map(|s| s["sessionId"].as_str().unwrap()).collect();
        assert_eq!(ids.len(), 2, "{r:?}");
        let open = r.iter().find(|s| s["sessionId"] == "s-open").unwrap();
        assert_eq!(
            (open["node"].as_str(), open["running"].as_bool(), open["status"].as_str()),
            (Some("agents"), Some(true), Some("idle"))
        );
        let gone = r.iter().find(|s| s["sessionId"] == "s-gone").unwrap();
        assert_eq!((gone["running"].as_bool(), gone["status"].as_str()), (Some(false), Some("ended")));
        let old = find(&app, "default", "billing").await.unwrap();
        assert_eq!((old[0]["sessionId"].as_str(), old[0]["status"].as_str()), (Some("s-old"), Some("ended")));
        assert_eq!(old[0]["cwd"], "/home/n/code/billing");
        // By folder, every word must match; and only what the caller may see.
        assert_eq!(find(&app, "default", "code infra").await.unwrap().len(), 1);
        assert!(
            r.iter().all(|s| target(s) == format!("{}@{}", s["tab"].as_str().unwrap(), s["node"].as_str().unwrap()))
        );
        assert!(find(&app, "default", "  ").await.unwrap().is_empty());
    }
}
