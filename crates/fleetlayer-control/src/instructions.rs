//! Fleet instructions (sc-8162): text an admin sets once for the tenant's agents, which every node writes where its
//! harnesses read their global instructions (`fleetlayer-node`'s `instructions.rs`).
//!
//! The text comes in parts: `everyone`, and `node:<pattern>` for the nodes a pattern matches (`*` matches any run of
//! characters). A node gets `everyone` and then each matching node part, in name order. Every change makes a new
//! version of the whole set, kept with who made it; nodes report the version they wrote. Nothing is sent to a node
//! until an admin has set something: a tenant at version 0 has no instructions.
//!
//! The admin CLI writes the database; the server's loop notices a new version within [`EVERY`] and sends it to every
//! node online, and a node that connects gets the current one. A node still behind an hour after a version was set,
//! while online, is a problem on `/healthz`.

use std::sync::Arc;
use std::time::Duration;

use fleetlayer_protocol::link as l;
use serde::Serialize;
use sqlx::Row;

use crate::App;
use crate::db::{Db, now_ms};

/// The most text the parts may hold together, so what any node gets stays within it.
pub const MAX_BYTES: usize = 64 * 1024;
const EVERY: Duration = Duration::from_secs(10);
/// After a failed send, the loop tries the node again this much later (and at once when it reconnects).
const RETRY_MS: i64 = 5 * 60_000;
/// A node online and still behind this long after a version was set is a problem.
const BEHIND_MS: i64 = 3_600_000;

pub const EVERYONE: &str = "everyone";

/// A part's name is `everyone` or `node:<pattern>`.
pub fn check_part(part: &str) -> Result<(), String> {
    if part == EVERYONE {
        return Ok(());
    }
    let Some(p) = part.strip_prefix("node:") else {
        return Err(format!("{part:?}: a part is `everyone` or `node:<pattern>` (a node name, with * for any run)"));
    };
    if p.is_empty() || !p.chars().all(|c| c.is_ascii_alphanumeric() || "-_.*".contains(c)) {
        return Err(format!("{part:?}: a node pattern is letters, digits, '-', '_', '.' and '*'"));
    }
    Ok(())
}

fn part_matches(part: &str, node: &str) -> bool {
    part == EVERYONE || part.strip_prefix("node:").is_some_and(|p| crate::acl::glob(p, node))
}

/// The tenant's current version (0: never set).
pub async fn version(db: &Db, tenant: &str) -> anyhow::Result<i64> {
    Ok(sqlx::query_scalar("SELECT COALESCE(MAX(version), 0) FROM instruction_versions WHERE tenant = ?")
        .bind(tenant)
        .fetch_one(db)
        .await?)
}

/// The current parts, by name (`everyone` first).
pub async fn parts(db: &Db, tenant: &str) -> anyhow::Result<Vec<(String, String)>> {
    let rows =
        sqlx::query("SELECT part, text FROM instruction_parts WHERE tenant = ?").bind(tenant).fetch_all(db).await?;
    let mut parts: Vec<(String, String)> = rows.iter().map(|r| (r.get(0), r.get(1))).collect();
    parts.sort_by(|a, b| (a.0 != EVERYONE, &a.0).cmp(&(b.0 != EVERYONE, &b.0)));
    Ok(parts)
}

/// What `node` gets: `everyone`, then the parts whose pattern matches it, a blank line between; None for nothing.
pub fn compose(parts: &[(String, String)], node: &str) -> Option<String> {
    let texts: Vec<&str> = parts.iter().filter(|(p, _)| part_matches(p, node)).map(|(_, t)| t.trim()).collect();
    let text = texts.into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n\n");
    (!text.is_empty()).then_some(text)
}

/// Set (`Some`) or clear (`None`) one part, as a new version. Answers the version, or None when nothing changed.
pub async fn set(db: &Db, tenant: &str, part: &str, text: Option<&str>, by: &str) -> anyhow::Result<Option<i64>> {
    check_part(part).map_err(anyhow::Error::msg)?;
    // IMMEDIATE: the read of the current text and the write happen with no other writer between them.
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    let v = write_part(&mut tx, tenant, part, text, by).await?;
    tx.commit().await?;
    Ok(v)
}

/// [`set`]'s work inside a transaction the caller holds (with `BEGIN IMMEDIATE`), so it can check more in the same one.
pub async fn write_part(
    tx: &mut sqlx::SqliteConnection,
    tenant: &str,
    part: &str,
    text: Option<&str>,
    by: &str,
) -> anyhow::Result<Option<i64>> {
    let text = text.map(str::trim_end).filter(|t| !t.trim().is_empty());
    let rows = sqlx::query("SELECT part, text FROM instruction_parts WHERE tenant = ?")
        .bind(tenant)
        .fetch_all(&mut *tx)
        .await?;
    let current: Vec<(String, String)> = rows.iter().map(|r| (r.get(0), r.get(1))).collect();
    let old = current.iter().find(|(p, _)| p == part).map(|(_, t)| t.as_str());
    if old == text {
        return Ok(None);
    }
    if let Some(t) = text {
        let others: usize = current.iter().filter(|(p, _)| p != part).map(|(_, t)| t.len()).sum();
        anyhow::ensure!(
            others + t.len() <= MAX_BYTES,
            "the instructions would be {} KB, over the {} KB they may hold together: every agent reads them in every \
             session, so keep them short",
            (others + t.len()).div_ceil(1024),
            MAX_BYTES / 1024
        );
    }
    let v: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(version), 0) + 1 FROM instruction_versions WHERE tenant = ?")
        .bind(tenant)
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO instruction_versions (tenant, version, part, text, by, at) VALUES (?, ?, ?, ?, ?, ?)")
        .bind(tenant)
        .bind(v)
        .bind(part)
        .bind(text)
        .bind(by)
        .bind(now_ms())
        .execute(&mut *tx)
        .await?;
    match text {
        Some(t) => {
            sqlx::query(
                "INSERT INTO instruction_parts (tenant, part, text) VALUES (?, ?, ?)
                 ON CONFLICT (tenant, part) DO UPDATE SET text = excluded.text",
            )
            .bind(tenant)
            .bind(part)
            .bind(t)
            .execute(&mut *tx)
            .await?;
        }
        None => {
            sqlx::query("DELETE FROM instruction_parts WHERE tenant = ? AND part = ?")
                .bind(tenant)
                .bind(part)
                .execute(&mut *tx)
                .await?;
        }
    }
    Ok(Some(v))
}

/// Characters in `text` that change how it reads without showing themselves (`plain::is_hidden`: tags, bidi overrides,
/// zero-widths, control characters), a carriage return not followed by a newline, and line or paragraph separators:
/// each as `line N: U+XXXX`. Instructions every agent obeys must read the same to the person as to the agents.
pub fn hidden_chars(text: &str) -> Vec<String> {
    let mut out = vec![];
    let mut line = 1;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let bad = match c {
            '\n' => {
                line += 1;
                false
            }
            '\r' => chars.peek() != Some(&'\n'),
            '\u{2028}' | '\u{2029}' => true,
            c => fleetlayer_protocol::plain::is_hidden(c),
        };
        if bad {
            out.push(format!("line {line}: U+{:04X}", c as u32));
        }
    }
    out
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    pub version: i64,
    pub part: String,
    pub text: Option<String>,
    pub by: String,
    pub at: i64,
}

/// The changes, newest first.
pub async fn history(db: &Db, tenant: &str, limit: i64) -> anyhow::Result<Vec<Change>> {
    let rows = sqlx::query(
        "SELECT version, part, text, by, at FROM instruction_versions WHERE tenant = ? ORDER BY version DESC LIMIT ?",
    )
    .bind(tenant)
    .bind(limit)
    .fetch_all(db)
    .await?;
    Ok(rows
        .iter()
        .map(|r| Change { version: r.get(0), part: r.get(1), text: r.get(2), by: r.get(3), at: r.get(4) })
        .collect())
}

/// Each node's applied version, the time it wrote it and its latest error: (node, version, at, error).
pub async fn applied(db: &Db, tenant: &str) -> anyhow::Result<Vec<(String, i64, Option<i64>, Option<String>)>> {
    let rows = sqlx::query("SELECT node, version, at, error FROM instruction_applied WHERE tenant = ? ORDER BY node")
        .bind(tenant)
        .fetch_all(db)
        .await?;
    Ok(rows.iter().map(|r| (r.get(0), r.get(1), r.get(2), r.get(3))).collect())
}

/// Send `node` the current instructions (when there's a version) and record what it answers.
pub async fn push_to(app: &App, tenant: &str, node: &str) {
    let db = &app.db;
    let (v, parts) = match (version(db, tenant).await, parts(db, tenant).await) {
        (Ok(v), Ok(p)) => (v, p),
        (Err(e), _) | (_, Err(e)) => {
            tracing::warn!(node, "reading fleet instructions: {e}");
            return;
        }
    };
    if v == 0 {
        return;
    }
    let Some(peer) = app.links.peer(tenant, node).await else { return };
    let msg = l::Instructions { version: v, text: compose(&parts, node) };
    let r: Result<serde_json::Value, _> =
        peer.request_within(l::method::INSTRUCTIONS, &msg, Duration::from_secs(30)).await;
    let now = now_ms();
    let (applied, error) = match r {
        Ok(a) => (a["applied"].as_i64(), None),
        Err(e) if e.code == fleetlayer_protocol::rpc::code::METHOD_NOT_FOUND => {
            (None, Some("the node is too old to write fleet instructions: update it".to_string()))
        }
        Err(e) => (None, Some(e.message)),
    };
    if let Some(e) = &error {
        tracing::warn!(node, version = v, "sending fleet instructions: {e}");
    }
    let q = sqlx::query(
        "INSERT INTO instruction_applied (tenant, node, version, at, tried_at, error) VALUES (?, ?, COALESCE(?, 0), ?, ?, ?)
         ON CONFLICT (tenant, node) DO UPDATE SET
           version = COALESCE(?, version), at = COALESCE(?, at), tried_at = excluded.tried_at, error = excluded.error",
    )
    .bind(tenant)
    .bind(node)
    .bind(applied)
    .bind(applied.map(|_| now))
    .bind(now)
    .bind(&error)
    .bind(applied)
    .bind(applied.map(|_| now))
    .execute(db)
    .await;
    if let Err(e) = q {
        tracing::warn!(node, "recording fleet instructions applied: {e}");
    }
}

/// Tenants with a version, and it.
async fn versions(db: &Db) -> anyhow::Result<Vec<(String, i64)>> {
    let rows = sqlx::query("SELECT tenant, MAX(version), MAX(at) FROM instruction_versions GROUP BY tenant")
        .fetch_all(db)
        .await?;
    Ok(rows.iter().map(|r| (r.get(0), r.get(1))).collect())
}

/// One pass: every online node behind its tenant's version is sent it (one that failed, again after [`RETRY_MS`]).
pub async fn tick(app: &App) -> anyhow::Result<()> {
    let now = now_ms();
    for (tenant, v) in versions(&app.db).await? {
        let rows = sqlx::query("SELECT node, version, tried_at, error FROM instruction_applied WHERE tenant = ?")
            .bind(&tenant)
            .fetch_all(&app.db)
            .await?;
        let state: std::collections::HashMap<String, (i64, Option<i64>, Option<String>)> =
            rows.iter().map(|r| (r.get(0), (r.get(1), r.get(2), r.get(3)))).collect();
        for node in app.links.online(&tenant).await {
            let due = match state.get(&node) {
                None => true,
                Some((applied, tried, error)) => {
                    *applied < v && (error.is_none() || tried.is_none_or(|t| t < now - RETRY_MS))
                }
            };
            if due {
                push_to(app, &tenant, &node).await;
            }
        }
    }
    Ok(())
}

pub async fn run(app: Arc<App>) {
    loop {
        // Decided proposals first: an applied one is a new version this same pass sends.
        if let Err(e) = crate::proposals::tick(&app).await {
            tracing::warn!("acting on fleet instructions proposals: {e}");
        }
        if let Err(e) = tick(&app).await {
            tracing::warn!("sending fleet instructions: {e}");
        }
        tokio::time::sleep(EVERY).await;
    }
}

/// For `/healthz`: online nodes still behind an hour after their tenant's version was set.
pub async fn problems(app: &App) -> Vec<String> {
    let mut out = vec![];
    let Ok(rows) = sqlx::query(
        "SELECT tenant, version, at FROM instruction_versions v
         WHERE version = (SELECT MAX(version) FROM instruction_versions w WHERE w.tenant = v.tenant)",
    )
    .fetch_all(&app.db)
    .await
    else {
        return out;
    };
    let now = now_ms();
    for r in rows {
        let (tenant, v, at): (String, i64, i64) = (r.get(0), r.get(1), r.get(2));
        if at > now - BEHIND_MS {
            continue;
        }
        let state: std::collections::HashMap<String, (i64, Option<String>)> =
            applied(&app.db, &tenant).await.unwrap_or_default().into_iter().map(|(n, v, _, e)| (n, (v, e))).collect();
        for node in app.links.online(&tenant).await {
            let (have, error) = state.get(&node).cloned().unwrap_or((0, None));
            if have < v {
                out.push(format!(
                    "node {node} hasn't written fleet instructions version {v} (it has {have}){}",
                    error.map(|e| format!(": {e}")).unwrap_or_default()
                ));
            }
        }
    }
    out
}

/// About how many tokens a text costs an agent (four bytes each), for `instructions show`.
pub fn approx_tokens(text: &str) -> usize {
    text.len().div_ceil(4)
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use fleetlayer_plugin::{Handler, Peer};
    use fleetlayer_protocol::rpc::RpcError;
    use serde_json::{Value, json};
    use tokio::sync::{Mutex, mpsc};

    use super::*;
    use crate::link::NodeConn;

    async fn app() -> Arc<App> {
        Arc::new(App {
            db: crate::db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: None,
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        })
    }

    #[derive(Default)]
    struct FakeNode {
        got: Mutex<Vec<Value>>,
        old: bool,
    }

    #[async_trait]
    impl Handler for FakeNode {
        async fn request(&self, _peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
            if self.old {
                return Err(RpcError::method_not_found(method));
            }
            assert_eq!(method, l::method::INSTRUCTIONS);
            self.got.lock().await.push(p.clone());
            Ok(json!({"applied": p["version"]}))
        }
    }

    struct Nothing;
    #[async_trait]
    impl Handler for Nothing {
        async fn request(&self, _peer: &Peer, method: &str, _p: Value) -> Result<Value, RpcError> {
            Err(RpcError::method_not_found(method))
        }
    }

    async fn link(app: &App, node: &str, old: bool) -> Arc<FakeNode> {
        let (a_tx, a_rx) = mpsc::channel(16);
        let (b_tx, b_rx) = mpsc::channel(16);
        let fake = Arc::new(FakeNode { old, ..Default::default() });
        let (control_side, _) = fleetlayer_plugin::connect_frames(a_rx, b_tx, Arc::new(Nothing));
        let (_node_side, _) = fleetlayer_plugin::connect_frames(b_rx, a_tx, fake.clone());
        app.links.nodes.lock().await.insert(("default".into(), node.into()), NodeConn { peer: control_side, conn: 0 });
        fake
    }

    #[test]
    fn parts_are_named_and_composed_per_node() {
        assert!(check_part("everyone").is_ok() && check_part("node:build-*").is_ok());
        for bad in ["role:x", "node:", "node:a b", "Everyone", "node:a/b"] {
            assert!(check_part(bad).is_err(), "{bad}");
        }
        let parts = vec![
            ("everyone".to_string(), "Be brief.\n".to_string()),
            ("node:build-*".to_string(), "Builds go on the build server.".to_string()),
            ("node:laptop".to_string(), "This is a laptop.".to_string()),
        ];
        assert_eq!(compose(&parts, "build-1").unwrap(), "Be brief.\n\nBuilds go on the build server.");
        assert_eq!(compose(&parts, "home").unwrap(), "Be brief.");
        assert_eq!(compose(&parts[1..], "home"), None);
        assert_eq!(approx_tokens("abcde"), 2);
        assert!(hidden_chars("Plain text.\r\nWith CRLF and\ttabs.\n").is_empty());
        assert_eq!(
            hidden_chars("ok\nbad\u{E0041}\u{202E}\rx\u{2028}"),
            ["line 2: U+E0041", "line 2: U+202E", "line 2: U+000D", "line 2: U+2028"]
        );
    }

    #[tokio::test]
    async fn versions_history_and_the_size_cap() {
        let app = app().await;
        let db = &app.db;
        assert_eq!(version(db, "default").await.unwrap(), 0);
        assert_eq!(set(db, "default", "everyone", Some("Be brief.\n"), "sam").await.unwrap(), Some(1));
        // The same text again is no new version.
        assert_eq!(set(db, "default", "everyone", Some("Be brief."), "sam").await.unwrap(), None);
        assert_eq!(set(db, "default", "node:ci", Some("CI."), "sam").await.unwrap(), Some(2));
        assert_eq!(set(db, "default", "node:ci", None, "kim").await.unwrap(), Some(3));
        assert_eq!(set(db, "default", "node:ci", None, "kim").await.unwrap(), None);
        assert_eq!(parts(db, "default").await.unwrap(), vec![("everyone".into(), "Be brief.".into())]);
        let h = history(db, "default", 10).await.unwrap();
        assert_eq!(
            h.iter().map(|c| (c.version, c.by.as_str())).collect::<Vec<_>>(),
            [(3, "kim"), (2, "sam"), (1, "sam")]
        );
        assert_eq!(h[0].text, None);
        let big = "x".repeat(MAX_BYTES);
        let e = set(db, "default", "node:a", Some(&big), "sam").await.unwrap_err().to_string();
        assert!(e.contains("64 KB"), "{e}");
        assert_eq!(version(db, "default").await.unwrap(), 3, "a refused change makes no version");
        assert!(set(db, "default", "role:x", Some("y"), "sam").await.is_err());
    }

    #[tokio::test]
    async fn nodes_get_nothing_until_set_then_each_version_once() {
        let app = app().await;
        let home = link(&app, "home", false).await;
        let ci = link(&app, "ci", false).await;
        tick(&app).await.unwrap();
        assert!(home.got.lock().await.is_empty(), "nothing is sent before an admin sets instructions");

        set(&app.db, "default", "everyone", Some("Be brief."), "sam").await.unwrap();
        set(&app.db, "default", "node:ci", Some("Run the suite."), "sam").await.unwrap();
        tick(&app).await.unwrap();
        tick(&app).await.unwrap();
        let got = home.got.lock().await.clone();
        assert_eq!(got, vec![json!({"version": 2, "text": "Be brief."})], "sent once");
        assert_eq!(ci.got.lock().await[0], json!({"version": 2, "text": "Be brief.\n\nRun the suite."}));

        // Cleared: the node is told there's nothing (so it removes what it wrote).
        set(&app.db, "default", "everyone", None, "sam").await.unwrap();
        tick(&app).await.unwrap();
        assert_eq!(home.got.lock().await.last().unwrap(), &json!({"version": 3}));
        let a = applied(&app.db, "default").await.unwrap();
        assert!(a.iter().all(|(_, v, at, e)| *v == 3 && at.is_some() && e.is_none()), "{a:?}");
        assert!(problems(&app).await.is_empty());
    }

    #[tokio::test]
    async fn a_node_behind_for_an_hour_is_a_problem() {
        let app = app().await;
        link(&app, "old", true).await;
        set(&app.db, "default", "everyone", Some("Be brief."), "sam").await.unwrap();
        tick(&app).await.unwrap();
        let a = applied(&app.db, "default").await.unwrap();
        assert_eq!(a[0].1, 0);
        assert!(a[0].3.as_deref().unwrap().contains("too old"));
        assert!(problems(&app).await.is_empty(), "not within the hour");
        sqlx::query("UPDATE instruction_versions SET at = at - 2 * 3600000").execute(&app.db).await.unwrap();
        let p = problems(&app).await;
        assert_eq!(p.len(), 1);
        assert!(
            p[0].contains("node old hasn't written fleet instructions version 1") && p[0].contains("too old"),
            "{p:?}"
        );
    }
}
