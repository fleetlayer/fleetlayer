//! Readings (`docs/protocol.md` section 9): numbers nodes publish, such as account usage and token health. The control
//! plane keeps the newest per kind, key and source node, and passes each new one to every linked node subscribed to
//! its kind that may read the source node.

use serde_json::{Value, json};
use sqlx::Row;

use crate::App;
use crate::db::Db;

/// Store readings from `node` and pass them on. A reading is `{kind, key, at, data}`; its `node` is set here.
pub async fn publish(app: &App, tenant: &str, node: &str, readings: Vec<Value>) -> anyhow::Result<()> {
    let mut stored = vec![];
    for mut r in readings {
        let (Some(kind), Some(key)) = (r["kind"].as_str().map(str::to_string), r["key"].as_str().map(str::to_string))
        else {
            continue;
        };
        // A time in the future would make a reading the newest for good: no later than now, with a little skew.
        let now = jiff::Timestamp::now();
        let at = r["at"]
            .as_str()
            .and_then(|s| s.parse::<jiff::Timestamp>().ok())
            .unwrap_or(now)
            .min(now + jiff::SignedDuration::from_mins(5));
        r["node"] = json!(node);
        r["at"] = json!(at.to_string());
        sqlx::query(
            "INSERT INTO readings (tenant, kind, key, node, at, data) VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT (tenant, kind, key, node) DO UPDATE SET at = excluded.at, data = excluded.data
             WHERE excluded.at >= readings.at",
        )
        .bind(tenant)
        .bind(&kind)
        .bind(&key)
        .bind(node)
        .bind(at.as_millisecond())
        .bind(r["data"].to_string())
        .execute(&app.db)
        .await?;
        if let Err(e) = remember(&app.db, tenant, &kind, &key, node, at.as_millisecond(), &r["data"]).await {
            tracing::warn!("keeping a {kind} reading's history: {e}");
        }
        stored.push(r);
    }
    if stored.is_empty() {
        return Ok(());
    }
    if stored.iter().any(|r| r["kind"].as_str().is_some_and(|k| k.ends_with(".usage"))) {
        crate::usage::check(app, tenant).await;
    }
    // A node's pinned bundle key against the key its source publishes (sc-8849).
    if stored.iter().any(|r| matches!(r["kind"].as_str(), Some("sync.pin" | "bundle.signing_key")))
        && let Err(e) = crate::pin_check::check(app, tenant).await
    {
        tracing::warn!("comparing nodes' bundle pins with their sources' keys: {e}");
    }
    // Pass them on to subscribed nodes that may read this node.
    let subs: Vec<((String, String), Vec<String>)> =
        app.links.reading_kinds.lock().await.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    for ((t, sub), kinds) in subs {
        if t != tenant {
            continue;
        }
        if sub != node && !crate::authz::may_read(app, tenant, &format!("-@{sub}"), &format!("-@{node}")).await {
            continue;
        }
        let mine: Vec<&Value> =
            stored.iter().filter(|r| kinds.iter().any(|k| r["kind"].as_str() == Some(k.as_str()))).collect();
        if mine.is_empty() {
            continue;
        }
        if let Some(peer) = app.links.peer(tenant, &sub).await {
            peer.notify(fleetlayer_protocol::link::method::READING_UPDATE, &json!({"readings": mine}));
        }
    }
    Ok(())
}

/// How often a usage reading that hasn't changed goes into the history.
const HISTORY_EVERY_MS: i64 = 5 * 60 * 1000;

/// What of a reading goes into the history (`reading_history`), if anything: a usage reading (`*.usage`) or token
/// totals (`*.tokens`) whole, an account's plan (`*.signin_age`'s `tier`) alone.
fn for_history(kind: &str, data: &Value) -> Option<Value> {
    if kind.ends_with(".usage") || kind.ends_with(".tokens") {
        return Some(data.clone());
    }
    if kind.ends_with(".signin_age") {
        return data["tier"].as_str().map(|t| json!({"tier": t}));
    }
    None
}

/// The figures that matter for a usage reading's history, without when or where it was read.
fn figures(v: &Value) -> Value {
    json!({"fiveHour": v["fiveHour"], "sevenDay": v["sevenDay"], "models": v["models"], "tier": v["tier"],
        "since": v["since"]})
}

/// Add a reading to the history: a usage reading at most every five minutes unless a figure changed, a plan only when
/// it changed.
async fn remember(
    db: &Db,
    tenant: &str,
    kind: &str,
    key: &str,
    node: &str,
    at: i64,
    data: &Value,
) -> anyhow::Result<()> {
    let Some(data) = for_history(kind, data) else { return Ok(()) };
    let last = sqlx::query(
        "SELECT at, data FROM reading_history WHERE tenant = ? AND kind = ? AND key = ? AND node = ? ORDER BY at DESC LIMIT 1",
    )
    .bind(tenant)
    .bind(kind)
    .bind(key)
    .bind(node)
    .fetch_optional(db)
    .await?;
    if let Some(row) = last {
        let (last_at, last_data): (i64, String) = (row.get(0), row.get(1));
        let last_data: Value = serde_json::from_str(&last_data).unwrap_or(Value::Null);
        let changed = figures(&last_data) != figures(&data);
        let plan = kind.ends_with(".signin_age");
        if at <= last_at || (!changed && (plan || at - last_at < HISTORY_EVERY_MS)) {
            return Ok(());
        }
    }
    sqlx::query("INSERT OR IGNORE INTO reading_history (tenant, kind, key, node, at, data) VALUES (?, ?, ?, ?, ?, ?)")
        .bind(tenant)
        .bind(kind)
        .bind(key)
        .bind(node)
        .bind(at)
        .bind(data.to_string())
        .execute(db)
        .await?;
    Ok(())
}

#[cfg(test)]
pub async fn remember_for_test(db: &Db, kind: &str, at: i64, data: &Value) {
    // As `publish` does: the newest reading first, which also names the kind for `history`.
    sqlx::query(
        "INSERT INTO readings (tenant, kind, key, node, at, data) VALUES ('default', ?, 'acct', 'hub', ?, ?)
         ON CONFLICT (tenant, kind, key, node) DO UPDATE SET at = excluded.at, data = excluded.data
         WHERE excluded.at >= readings.at",
    )
    .bind(kind)
    .bind(at)
    .bind(data.to_string())
    .execute(db)
    .await
    .unwrap();
    remember(db, "default", kind, "acct", "hub", at, data).await.unwrap();
}

/// One reading from the history: `{kind, key, node, at (ms), data}`.
#[derive(Debug, Clone)]
pub struct Past {
    pub kind: String,
    pub key: String,
    pub node: String,
    pub at: i64,
    pub data: Value,
}

/// The history of the kinds ending in `suffix` (`.usage`, `.signin_age`) since `since` (ms), oldest first.
///
/// One query per kind, each a range on the `(tenant, kind, at)` index. `kind LIKE '%.usage'` couldn't use the index,
/// so every call read the whole history, and the usage checks make several calls a minute (sc-13078). The kinds come
/// from `readings`, which holds a row for every kind the history has: each history row is written with one.
pub async fn history(db: &Db, tenant: &str, suffix: &str, since: i64) -> anyhow::Result<Vec<Past>> {
    let mut out = vec![];
    for kind in kinds(db, tenant).await?.into_iter().filter(|k| k.ends_with(suffix)) {
        let rows = sqlx::query(
            "SELECT key, node, at, data FROM reading_history WHERE tenant = ? AND kind = ? AND at >= ? ORDER BY at",
        )
        .bind(tenant)
        .bind(&kind)
        .bind(since)
        .fetch_all(db)
        .await?;
        out.extend(rows.into_iter().map(|r| Past {
            kind: kind.clone(),
            key: r.get(0),
            node: r.get(1),
            at: r.get(2),
            data: serde_json::from_str(&r.get::<String, _>(3)).unwrap_or(Value::Null),
        }));
    }
    // Oldest first across the kinds, as one query gave them; stable, so equal times keep their kind's order.
    out.sort_by_key(|p| p.at);
    Ok(out)
}

/// Detail is kept this long, then thinned to the first reading of each hour.
const HISTORY_DETAIL_MS: i64 = 14 * 24 * 3600 * 1000;
/// Then deleted after this long.
const HISTORY_KEEP_MS: i64 = 400 * 24 * 3600 * 1000;

/// How far back each thinning looks past the detail cut-off. It runs every hour, so everything older was thinned
/// before; two days covers a control plane that was down for a while.
const THIN_WINDOW_MS: i64 = 2 * 24 * 3600 * 1000;
/// Rows deleted per statement, so writes waiting behind a prune wait for one batch, not the whole of it.
const PRUNE_BATCH: i64 = 500;

/// Thin and delete old history (`HISTORY_DETAIL_MS`, `HISTORY_KEEP_MS`). Answers how many rows went.
///
/// Both work on a range of the `at` index, in batches with a pause between them. A single statement over the whole
/// history held the write lock for 7 s on a 1.2 GB database, and every reading waited behind it (sc-13078).
pub async fn prune_history(db: &Db) -> anyhow::Result<u64> {
    prune_history_at(db, crate::db::now_ms()).await
}

async fn prune_history_at(db: &Db, now: i64) -> anyhow::Result<u64> {
    let mut total = 0;
    loop {
        let gone = sqlx::query(
            "DELETE FROM reading_history WHERE rowid IN (SELECT rowid FROM reading_history WHERE at < ? LIMIT ?)",
        )
        .bind(now - HISTORY_KEEP_MS)
        .bind(PRUNE_BATCH)
        .execute(db)
        .await?
        .rows_affected();
        total += gone;
        if gone < PRUNE_BATCH as u64 {
            break;
        }
        tokio::time::sleep(crate::db::PRUNE_PAUSE).await;
    }
    // Whole hours, so no hour is split between the window and what's older.
    let to = now - HISTORY_DETAIL_MS;
    let from = (to - THIN_WINDOW_MS).div_euclid(HOUR_MS) * HOUR_MS;
    let to_hour = to.div_euclid(HOUR_MS) * HOUR_MS;
    let mut hour = from;
    while hour < to_hour {
        let thinned = sqlx::query(
            "DELETE FROM reading_history WHERE at >= ?1 AND at < ?2 AND rowid NOT IN (
               SELECT MIN(rowid) FROM reading_history WHERE at >= ?1 AND at < ?2 GROUP BY tenant, kind, key, node)",
        )
        .bind(hour)
        .bind(hour + HOUR_MS)
        .execute(db)
        .await?
        .rows_affected();
        total += thinned;
        hour += HOUR_MS;
        if thinned > 0 {
            tokio::time::sleep(crate::db::PRUNE_PAUSE).await;
        }
    }
    Ok(total)
}

const HOUR_MS: i64 = 3600 * 1000;

/// The newest reading of each key and source node, for the given kinds.
pub async fn latest(db: &Db, tenant: &str, kinds: &[String]) -> anyhow::Result<Vec<Value>> {
    let mut out = vec![];
    for kind in kinds {
        let rows =
            sqlx::query("SELECT key, node, at, data FROM readings WHERE tenant = ? AND kind = ? ORDER BY key, node")
                .bind(tenant)
                .bind(kind)
                .fetch_all(db)
                .await?;
        for r in rows {
            let at = jiff::Timestamp::from_millisecond(r.get::<i64, _>(2)).map(|t| t.to_string()).unwrap_or_default();
            let data: String = r.get(3);
            out.push(json!({"kind": kind, "key": r.get::<String, _>(0), "node": r.get::<String, _>(1), "at": at,
                "data": serde_json::from_str::<Value>(&data).unwrap_or(Value::Null)}));
        }
    }
    Ok(out)
}

/// Each node whose last `node.status` says it hasn't anchored some other node's sealing keys, as a sentence: with
/// session names sealed, its sends by name to those nodes are refused (sc-10511). What a node said, for a warning:
/// the node itself decides what it seals to.
pub async fn anchoring_gaps(db: &Db, tenant: &str) -> anyhow::Result<Vec<String>> {
    let mut out = vec![];
    for r in latest(db, tenant, &["node.status".to_string()]).await? {
        let missing: Vec<&str> =
            r["data"]["anchoring"]["missing"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        if !missing.is_empty() {
            out.push(format!(
                "node {} hasn't anchored {}'s keys, so it can't send to sessions there by name \
                 (`fleetlayer identity status --fleet`)",
                r["key"].as_str().unwrap_or("?"),
                missing.join(", ")
            ));
        }
    }
    Ok(out)
}

/// Logs [`anchoring_gaps`] at start while session names are sealed: a node's sends by name to the nodes it hasn't
/// anchored are refused (sc-10511).
pub async fn warn_anchoring_gaps(db: &Db, tenant: &str) -> anyhow::Result<()> {
    for gap in anchoring_gaps(db, tenant).await? {
        tracing::warn!("session names are sealed, but {gap}");
    }
    Ok(())
}

/// Every kind of reading there is, for `GET /v1/readings` without `?kind=`.
pub async fn kinds(db: &Db, tenant: &str) -> anyhow::Result<Vec<String>> {
    Ok(sqlx::query_scalar("SELECT DISTINCT kind FROM readings WHERE tenant = ? ORDER BY kind")
        .bind(tenant)
        .fetch_all(db)
        .await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_reading_from_the_future_is_brought_back_to_now() {
        let app = App {
            db: crate::db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: Default::default(),
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        };
        let far = "2099-01-01T00:00:00Z";
        publish(&app, "default", "laptop", vec![json!({"kind": "spend.month", "key": "k", "at": far, "data": {}})])
            .await
            .unwrap();
        let r = latest(&app.db, "default", &["spend.month".into()]).await.unwrap();
        let at: jiff::Timestamp = r[0]["at"].as_str().unwrap().parse().unwrap();
        assert!(at < jiff::Timestamp::now() + jiff::SignedDuration::from_mins(6), "{at}");
    }

    #[tokio::test]
    async fn the_newest_reading_per_key_and_node_is_kept() {
        let db = crate::db::open_memory().await.unwrap();
        let put = |node: &'static str, at: &'static str, pct: i64| {
            let db = db.clone();
            async move {
                sqlx::query(
                    "INSERT INTO readings (tenant, kind, key, node, at, data) VALUES ('default', 'claude.usage', 'u1', ?, ?, ?)
                     ON CONFLICT (tenant, kind, key, node) DO UPDATE SET at = excluded.at, data = excluded.data
                     WHERE excluded.at >= readings.at",
                )
                .bind(node)
                .bind(at.parse::<jiff::Timestamp>().unwrap().as_millisecond())
                .bind(json!({"sevenDay": pct}).to_string())
                .execute(&db)
                .await
                .unwrap();
            }
        };
        put("hub", "2026-11-26T01:00:00Z", 40).await;
        put("hub", "2026-11-26T02:00:00Z", 50).await;
        put("hub", "2026-11-26T01:30:00Z", 45).await; // older: ignored
        put("laptop", "2026-11-26T01:00:00Z", 41).await;
        let l = latest(&db, "default", &["claude.usage".into()]).await.unwrap();
        assert_eq!(l.len(), 2);
        let hub = l.iter().find(|r| r["node"] == "hub").unwrap();
        assert_eq!(hub["data"]["sevenDay"], 50);
    }

    #[tokio::test]
    async fn a_node_that_hasnt_anchored_another_is_named_with_the_nodes_it_misses() {
        let db = crate::db::open_memory().await.unwrap();
        for (node, anchoring) in [
            ("home", json!({"anchored": ["laptop"], "missing": ["build", "phone"]})),
            ("laptop", json!({"anchored": ["home", "build", "phone"], "missing": []})),
            ("old", Value::Null),
        ] {
            sqlx::query("INSERT INTO readings (tenant, kind, key, node, at, data) VALUES ('default', 'node.status', ?, ?, 1, ?)")
                .bind(node)
                .bind(node)
                .bind(json!({"healthy": true, "anchoring": anchoring}).to_string())
                .execute(&db)
                .await
                .unwrap();
        }
        let gaps = anchoring_gaps(&db, "default").await.unwrap();
        assert_eq!(gaps.len(), 1, "{gaps:?}");
        assert!(gaps[0].starts_with("node home hasn't anchored build, phone's keys"), "{}", gaps[0]);
    }

    async fn put_history(db: &Db, kind: &str, node: &str, at: i64) {
        sqlx::query(
            "INSERT OR IGNORE INTO readings (tenant, kind, key, node, at, data) VALUES ('default', ?, 'a', ?, ?, '{}')",
        )
        .bind(kind)
        .bind(node)
        .bind(at)
        .execute(db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO reading_history (tenant, kind, key, node, at, data) VALUES ('default', ?, 'a', ?, ?, '{}')",
        )
        .bind(kind)
        .bind(node)
        .bind(at)
        .execute(db)
        .await
        .unwrap();
    }

    /// Each kind on its own index range, merged oldest first; other kinds left out (sc-13078).
    #[tokio::test]
    async fn history_reads_each_kind_and_merges_them_by_time() {
        let db = crate::db::open_memory().await.unwrap();
        put_history(&db, "claude.usage", "hub", 30).await;
        put_history(&db, "codex.usage", "hub", 20).await;
        put_history(&db, "claude.usage", "laptop", 10).await;
        put_history(&db, "claude.signin_age", "hub", 15).await;
        put_history(&db, "codex.usage", "hub", 5).await;
        let h = history(&db, "default", ".usage", 10).await.unwrap();
        let got: Vec<(&str, i64)> = h.iter().map(|p| (p.kind.as_str(), p.at)).collect();
        assert_eq!(got, [("claude.usage", 10), ("codex.usage", 20), ("claude.usage", 30)]);
    }

    /// Old history goes in batches; the thinning keeps each hour's first reading, and only looks at the last two days
    /// before the detail cut-off, which every earlier run has thinned already (sc-13078).
    #[tokio::test]
    async fn pruning_deletes_in_batches_and_thins_only_the_recent_window() {
        let db = crate::db::open_memory().await.unwrap();
        let day = 24 * HOUR_MS;
        let now = 1000 * day + 30 * 60 * 1000;
        // More than two batches past the keep limit.
        for i in 0..(PRUNE_BATCH * 2 + 7) {
            put_history(&db, "claude.usage", "old", now - HISTORY_KEEP_MS - 1 - i).await;
        }
        // Three in one hour just past the detail cut-off: thinned to the first.
        let hour = (now - HISTORY_DETAIL_MS - 5 * HOUR_MS).div_euclid(HOUR_MS) * HOUR_MS;
        for m in [0, 10, 20] {
            put_history(&db, "claude.usage", "recent", hour + m * 60 * 1000).await;
        }
        // Three in one hour well before the window: left as they are.
        let older = (now - HISTORY_DETAIL_MS - 5 * day).div_euclid(HOUR_MS) * HOUR_MS;
        for m in [0, 10, 20] {
            put_history(&db, "claude.usage", "older", older + m * 60 * 1000).await;
        }
        // Within the detail: kept whole.
        for m in [0, 10] {
            put_history(&db, "claude.usage", "fresh", now - day + m * 60 * 1000).await;
        }
        let gone = prune_history_at(&db, now).await.unwrap();
        assert_eq!(gone, (PRUNE_BATCH * 2 + 7 + 2) as u64);
        let left: Vec<(String, i64)> =
            sqlx::query_as("SELECT node, at FROM reading_history ORDER BY node, at").fetch_all(&db).await.unwrap();
        let count = |n: &str| left.iter().filter(|(node, _)| node == n).count();
        assert_eq!((count("old"), count("recent"), count("older"), count("fresh")), (0, 1, 3, 2), "{left:?}");
        assert!(left.contains(&("recent".into(), hour)), "the hour's first stays: {left:?}");
    }
}
