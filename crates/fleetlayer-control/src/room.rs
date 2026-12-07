//! Room on a node for one more session (`fleetlayer_protocol::room`, `capacity:` in node.yaml): each linked node's
//! limits from its `link/hello`, its sessions as last pushed, and its machine's newest `capacity.host` reading. A start,
//! resume or handoff onto a full node is refused before anything is asked or an approval spent, naming the nodes the
//! caller may start on that have room.
//!
//! A drained node (`fleetlayer node drain`, kept in `node_drains`) has no room whatever its limits, so its sessions can
//! hand themselves off elsewhere and nothing new starts there until it's undrained. [`run`] watches every linked node:
//! a `node.full` event on the `capacity` channel when a limited node fills or has room again, a `node.idle` event when
//! one with `idle_after` has had nothing working that long (and when work starts again), and a word to each session
//! refused for room in the last hour once a node has room for it.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use fleetlayer_protocol::room::{self, Limits};
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};

use crate::App;
use crate::db;

/// The reading a machine's figures come in (the capacity plugin's).
const CAPACITY_KIND: &str = "capacity.host";

/// One linked node, as the guard sees it.
#[derive(Debug, Clone)]
pub struct NodeRoom {
    pub node: String,
    pub limits: Limits,
    pub sessions: usize,
    /// Its machine's newest `capacity.host` data, when fresh.
    pub host: Option<Value>,
    pub has_harness: bool,
    /// Set while it's drained.
    pub drain: Option<Drain>,
    /// Its live sessions that are working or waiting on a person.
    pub busy: usize,
}

impl NodeRoom {
    pub fn full(&self) -> Option<String> {
        if let Some(d) = &self.drain {
            return Some(drain_words(&self.node, d));
        }
        room::full(&self.limits, self.sessions, self.host.as_ref())
    }
}

/// A drain: who asked, why, since when (milliseconds).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Drain {
    pub by: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub since: i64,
}

fn drain_words(node: &str, d: &Drain) -> String {
    let since = jiff::Timestamp::from_millisecond(d.since).map(|t| t.to_string()).unwrap_or_default();
    format!(
        "it's being drained (by {} since {since}{}); fleetlayer node drain --undo {node} lets it take sessions again",
        d.by,
        d.reason.as_deref().map(|r| format!(": {r}")).unwrap_or_default()
    )
}

/// Every drained node, by name.
pub async fn drains(db: &db::Db, tenant: &str) -> anyhow::Result<HashMap<String, Drain>> {
    let rows: Vec<(String, String, Option<String>, i64)> =
        sqlx::query_as("SELECT node, by_who, reason, since FROM node_drains WHERE tenant = ?")
            .bind(tenant)
            .fetch_all(db)
            .await?;
    Ok(rows.into_iter().map(|(n, by, reason, since)| (n, Drain { by, reason, since })).collect())
}

async fn drain_of(db: &db::Db, tenant: &str, node: &str) -> anyhow::Result<Option<Drain>> {
    let row: Option<(String, Option<String>, i64)> =
        sqlx::query_as("SELECT by_who, reason, since FROM node_drains WHERE tenant = ? AND node = ?")
            .bind(tenant)
            .bind(node)
            .fetch_optional(db)
            .await?;
    Ok(row.map(|(by, reason, since)| Drain { by, reason, since }))
}

/// The newest fresh `capacity.host` data for `node` on `machine`: the reading keyed by the machine's name, else one a
/// node on the same machine published (a Mac's reading goes by its LocalHostName, which may differ).
fn host_of<'a>(
    readings: &'a [Value],
    machines: &HashMap<String, String>,
    node: &str,
    now: jiff::Timestamp,
) -> Option<&'a Value> {
    let machine = machines.get(node)?;
    let fresh = |r: &&Value| {
        r["at"]
            .as_str()
            .and_then(|a| a.parse::<jiff::Timestamp>().ok())
            .is_some_and(|at| room::fresh(&r["data"], at, now))
    };
    let by_key = readings.iter().filter(fresh).find(|r| r["key"].as_str() == Some(machine.as_str()));
    by_key
        .or_else(|| {
            readings
                .iter()
                .filter(fresh)
                .find(|r| r["node"].as_str().and_then(|n| machines.get(n)).is_some_and(|m| m == machine))
        })
        .map(|r| &r["data"])
}

/// A session that's still open: not ended, and not reported stopped (as the dashboard counts them).
fn live(s: &Value) -> bool {
    s["ended"].is_null() && s["meta"]["running"].as_bool() != Some(false)
}

/// Every linked node with what the guard needs.
pub async fn table(app: &App, tenant: &str) -> anyhow::Result<Vec<NodeRoom>> {
    let online = app.links.online(tenant).await;
    let limits = app.links.capacity.lock().await.clone();
    let harnesses = app.links.harnesses.lock().await.clone();
    let machines: HashMap<String, String> = db::nodes(&app.db, tenant)
        .await?
        .into_iter()
        .filter_map(|n| Some((n.name, n.machine?.to_lowercase())))
        .collect();
    let mut counts: HashMap<String, (usize, usize)> = HashMap::new();
    for (node, s) in db::sessions(&app.db, tenant).await? {
        if live(&s) {
            let c = counts.entry(node).or_default();
            c.0 += 1;
            if matches!(s["meta"]["status"].as_str(), Some("working" | "blocked")) || !s["meta"]["prompt"].is_null() {
                c.1 += 1;
            }
        }
    }
    let drained = drains(&app.db, tenant).await?;
    let readings = crate::readings::latest(&app.db, tenant, &[CAPACITY_KIND.to_string()]).await?;
    let now = jiff::Timestamp::now();
    let mut out: Vec<NodeRoom> = online
        .iter()
        .map(|n| {
            let key = (tenant.to_string(), n.clone());
            NodeRoom {
                node: n.clone(),
                limits: limits.get(&key).cloned().unwrap_or_default(),
                sessions: counts.get(n).map_or(0, |c| c.0),
                host: host_of(&readings, &machines, n, now).cloned(),
                has_harness: harnesses.get(&key).is_some_and(|h| !h.is_empty()),
                drain: drained.get(n).cloned(),
                busy: counts.get(n).map_or(0, |c| c.1),
            }
        })
        .collect();
    out.sort_by(|a, b| a.node.cmp(&b.node));
    Ok(out)
}

/// Refused when `node` is full: why, and the nodes `caller` may start on that have room, emptiest first.
pub async fn check(app: &App, tenant: &str, caller: &str, node: &str) -> Result<(), RpcError> {
    // Most nodes set no limits and aren't drained: nothing more to look up.
    let limits = app.links.capacity.lock().await.get(&(tenant.to_string(), node.to_string())).cloned();
    if limits.as_ref().is_none_or(Limits::is_empty) && drain_of(&app.db, tenant, node).await.ok().flatten().is_none() {
        return Ok(());
    }
    let table = match table(app, tenant).await {
        Ok(t) => t,
        Err(e) => {
            // The guard keeps machines out of swap; it never stops work because its own lookup failed.
            tracing::warn!(node, "reading the nodes' room for a start: {e}");
            return Ok(());
        }
    };
    let Some(why) = table.iter().find(|r| r.node == node).and_then(NodeRoom::full) else { return Ok(()) };
    let with_room = with_room(app, tenant, caller, &table, node).await;
    let words: Vec<String> =
        with_room.iter().take(5).map(|r| room::room_words(&r.node, &r.limits, r.sessions, r.host.as_ref())).collect();
    tracing::info!(node, caller, why, "refused a start onto a full node");
    wait_for_room(app, tenant, caller).await;
    Err(RpcError::refused(room::refusal(node, &why, Some(&words))))
}

/// The nodes in `table` other than `except` that have room and that `caller` may start on (its own node, or one the
/// policy doesn't refuse it `start` on), emptiest first: a refusal's suggestions, and where a drained node's sessions
/// can go.
pub async fn with_room<'a>(
    app: &App,
    tenant: &str,
    caller: &str,
    table: &'a [NodeRoom],
    except: &str,
) -> Vec<&'a NodeRoom> {
    let caller_node = crate::route::split_target(caller).map(|(_, n)| n.to_string());
    let mut out: Vec<&NodeRoom> = vec![];
    for r in table.iter().filter(|r| r.node != except && r.has_harness && r.full().is_none()) {
        let mine = caller_node.as_deref() == Some(r.node.as_str());
        if mine
            || !matches!(
                crate::authz::dry(app, tenant, caller, "start", &format!("-@{}", r.node)).await,
                crate::authz::Dry::Denied
            )
        {
            out.push(r);
        }
    }
    // Emptiest first: the share of its cap in use, or its plain count with no cap.
    let load = |r: &NodeRoom| match r.limits.max_sessions {
        Some(m) => r.sessions as f64 / m as f64,
        None => r.sessions as f64 / 1000.0,
    };
    out.sort_by(|a, b| load(a).total_cmp(&load(b)));
    out
}

/// For the fleet listing: a node's limits, whether it's full now, and its drain.
pub fn listing(r: &NodeRoom) -> Value {
    json!({"limits": r.limits, "sessions": r.sessions, "full": r.full(), "drain": r.drain})
}

// ---------------------------------------------------------------- draining

/// What a `link/node_drain` asks.
#[derive(Debug, Default, Clone)]
pub struct DrainAsk {
    /// Let the node take sessions again.
    pub undo: bool,
    /// Hand off only to these nodes.
    pub to: Vec<String>,
    /// Move only these sessions (a tab, a session ID, or `project:<name>`), leaving the node open for new starts.
    pub only: Vec<String>,
    pub reason: Option<String>,
}

/// Whether session `s` is one `only` names: its tab or session ID, or `project:<name>` for its project (any case).
pub fn chosen(s: &Value, only: &[String]) -> bool {
    only.iter().any(|o| match o.strip_prefix("project:") {
        Some(p) => s["meta"]["project"].as_str().is_some_and(|sp| sp.eq_ignore_ascii_case(p.trim())),
        None => s["meta"]["tab"].as_str() == Some(o.as_str()) || s["sessionId"].as_str() == Some(o.as_str()),
    })
}

/// `link/node_drain`: drain `node` for `caller` (or undrain it, `undo`). Decided as `close` on `-@<node>` (its own
/// node's sessions and shell may drain it freely). Answers the node's live sessions, each with the node with room it
/// should hand off to (spread so none goes past its cap; only among `to` when given), for the caller to ask them.
/// With `only`, just those sessions, and the node isn't marked drained.
pub async fn drain(app: &App, tenant: &str, caller: &str, node: &str, ask: DrainAsk) -> Result<Value, RpcError> {
    let DrainAsk { undo, to, only, reason } = ask;
    let to = to.as_slice();
    if undo && !only.is_empty() {
        return Err(RpcError::invalid_params("--undo undoes a whole node's drain: leave out --only"));
    }
    let reason = reason.map(|r| r.trim().chars().take(200).collect::<String>()).filter(|r| !r.is_empty());
    if !db::nodes(&app.db, tenant).await.map_err(RpcError::internal)?.iter().any(|n| n.name == node) {
        return Err(RpcError::no_such(&format!("there's no node {node}"), vec![]));
    }
    let own = crate::route::split_target(caller).is_some_and(|(_, n)| n == node);
    if !own {
        crate::authz::check_why(app, tenant, caller, "close", &format!("-@{node}"), reason.as_deref()).await?;
    }
    let now = jiff::Timestamp::now().as_millisecond();
    if undo {
        let n = sqlx::query("DELETE FROM node_drains WHERE tenant = ? AND node = ?")
            .bind(tenant)
            .bind(node)
            .execute(&app.db)
            .await
            .map_err(RpcError::internal)?
            .rows_affected();
        if n > 0 {
            publish(
                app,
                tenant,
                "node.drain",
                node,
                format!("{node} takes sessions again (undrained by {caller})"),
                json!({"node": node, "state": "undrained", "by": caller}),
            )
            .await;
            app.links.fleet_touched();
        }
        return Ok(json!({"node": node, "drained": false, "was": n > 0}));
    }
    // A drain already under way keeps its start and who began it. Moving chosen sessions marks nothing.
    if only.is_empty() {
        sqlx::query(
            "INSERT INTO node_drains (tenant, node, by_who, reason, since) VALUES (?, ?, ?, ?, ?)
         ON CONFLICT (tenant, node) DO NOTHING",
        )
        .bind(tenant)
        .bind(node)
        .bind(caller)
        .bind(&reason)
        .bind(now)
        .execute(&app.db)
        .await
        .map_err(RpcError::internal)?;
        let d = drain_of(&app.db, tenant, node).await.map_err(RpcError::internal)?;
        if d.as_ref().is_some_and(|d| d.since == now) {
            publish(
                app,
                tenant,
                "node.drain",
                node,
                format!("{node} is being drained by {caller}: it starts nothing new"),
                json!({"node": node, "state": "draining", "by": caller, "reason": reason}),
            )
            .await;
            app.links.fleet_touched();
        }
    }
    let d = if only.is_empty() { drain_of(&app.db, tenant, node).await.map_err(RpcError::internal)? } else { None };
    let table = table(app, tenant).await.map_err(RpcError::internal)?;
    let mut targets: Vec<NodeRoom> = with_room(app, tenant, caller, &table, node)
        .await
        .into_iter()
        .filter(|r| to.is_empty() || to.contains(&r.node))
        .cloned()
        .collect();
    let mut sessions: Vec<Value> = db::sessions(&app.db, tenant)
        .await
        .map_err(RpcError::internal)?
        .into_iter()
        .filter(|(n, s)| n == node && live(s) && (only.is_empty() || chosen(s, &only)))
        .map(|(_, s)| s)
        .collect();
    sessions.sort_by(|a, b| a["meta"]["tab"].as_str().cmp(&b["meta"]["tab"].as_str()));
    let out: Vec<Value> = sessions
        .iter()
        .map(|s| {
            let target = assign(&mut targets);
            json!({"sessionId": s["sessionId"], "tab": s["meta"]["tab"], "cwd": s["cwd"],
                   "status": s["meta"]["status"], "blocked": !s["meta"]["prompt"].is_null(), "to": target})
        })
        .collect();
    let rooms: Vec<String> = with_room(app, tenant, caller, &table, node)
        .await
        .into_iter()
        .filter(|r| to.is_empty() || to.contains(&r.node))
        .map(|r| room::room_words(&r.node, &r.limits, r.sessions, r.host.as_ref()))
        .collect();
    Ok(json!({"node": node, "drained": only.is_empty(), "drain": d, "sessions": out, "withRoom": rooms}))
}

/// The emptiest node in `targets` that still has room for one more, counting it in; None when none has.
fn assign(targets: &mut [NodeRoom]) -> Option<String> {
    let load = |r: &NodeRoom| match r.limits.max_sessions {
        Some(m) => r.sessions as f64 / m as f64,
        None => r.sessions as f64 / 1000.0,
    };
    let t = targets
        .iter_mut()
        .filter(|r| r.limits.max_sessions.is_none_or(|m| r.sessions < m as usize))
        .min_by(|a, b| load(a).total_cmp(&load(b)))?;
    t.sessions += 1;
    Some(t.node.clone())
}

// ---------------------------------------------------------------- signals

/// How often [`run`] looks.
const EVERY: Duration = Duration::from_secs(30);
/// How long a session refused for room is told when room turns up.
const WAITER_TTL_MS: i64 = 3_600_000;
/// The channel node.full, node.idle and node.drain go on.
pub const CHANNEL: &str = "capacity";

/// What [`run`] last saw of one node.
#[derive(Debug, Clone, Default)]
pub struct Seen {
    full: bool,
    /// Since when nothing on it has worked (None: something is working).
    idle_since: Option<i64>,
    idle_told: bool,
}

/// A session refused for room: told once a node has room for it.
async fn wait_for_room(app: &App, tenant: &str, caller: &str) {
    // Only a session can be told: a shell, a person or a plugin isn't waiting in a tab.
    let Some((tab, _)) = crate::route::split_target(caller) else { return };
    if tab == "-" || tab.contains(':') || caller.starts_with("person:") {
        return;
    }
    let now = jiff::Timestamp::now().as_millisecond();
    let mut w = app.links.room_waiters.lock().await;
    w.retain(|(t, c, at)| !(t == tenant && c == caller) && now - at < WAITER_TTL_MS);
    w.push((tenant.to_string(), caller.to_string(), now));
}

/// Watch every linked node for its signals, until the control plane stops. Its last look is in `/healthz`.
pub async fn run(app: Arc<App>) {
    app.links.room_looked.store(jiff::Timestamp::now().as_millisecond(), std::sync::atomic::Ordering::Relaxed);
    let mut seen: HashMap<(String, String), Seen> = HashMap::new();
    loop {
        tokio::time::sleep(EVERY).await;
        let tenants: std::collections::BTreeSet<String> =
            app.links.nodes.lock().await.keys().map(|(t, _)| t.clone()).collect();
        let mut ok = true;
        for t in tenants {
            if let Err(e) = look(&app, &t, &mut seen, jiff::Timestamp::now().as_millisecond()).await {
                tracing::warn!(tenant = %t, "watching the nodes' room: {e}");
                ok = false;
            }
        }
        if ok {
            app.links.room_looked.store(jiff::Timestamp::now().as_millisecond(), std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// Whether [`run`] has stopped looking (`/healthz`): no good look for five minutes once it should have had one.
pub fn problem(app: &App, now_ms: i64) -> Option<String> {
    let last = app.links.room_looked.load(std::sync::atomic::Ordering::Relaxed);
    (last > 0 && now_ms - last > 300_000).then(|| {
        "the nodes' room hasn't been checked for five minutes (node.full and node.idle events stopped)".to_string()
    })
}

/// One look at a tenant's nodes: the events their changes make, and the waiters a node with room can take.
pub async fn look(app: &App, tenant: &str, seen: &mut HashMap<(String, String), Seen>, now: i64) -> anyhow::Result<()> {
    let table = table(app, tenant).await?;
    let mut room_now = false;
    for r in &table {
        let key = (tenant.to_string(), r.node.clone());
        let first = !seen.contains_key(&key);
        let s = seen.entry(key).or_default();
        let full = r.full();
        let limited = !r.limits.is_empty();
        // Fills or has room again: a limited node only. The first look after a restart says nothing (whoever listens
        // heard it before), except that a node with room can take waiters.
        if limited && !first && full.is_some() != s.full {
            let (state, summary) = match &full {
                Some(why) => ("full", format!("{} is full: {why}", r.node)),
                None => (
                    "room",
                    format!(
                        "{} has room again: {}",
                        r.node,
                        room::room_words(&r.node, &r.limits, r.sessions, r.host.as_ref())
                    ),
                ),
            };
            publish(
                app,
                tenant,
                "node.full",
                &r.node,
                summary,
                json!({"node": r.node, "state": state, "why": full,
                "sessions": r.sessions, "maxSessions": r.limits.max_sessions,
                "swapUsed": r.host.as_ref().and_then(|h| h["swapUsed"].as_u64())}),
            )
            .await;
        }
        if full.is_none() && r.has_harness && (first || s.full) {
            room_now = true;
        }
        s.full = full.is_some();
        // Idle: nothing working or waiting on a person, for its idle_after.
        if let Some(after) = r.limits.idle_after {
            if r.busy == 0 {
                let since = *s.idle_since.get_or_insert(now);
                if !s.idle_told && now - since >= after as i64 * 1000 {
                    s.idle_told = true;
                    let mins = (now - since) / 60_000;
                    publish(
                        app,
                        tenant,
                        "node.idle",
                        &r.node,
                        format!("{} has had nothing working for {mins} min ({} sessions open)", r.node, r.sessions),
                        json!({"node": r.node, "state": "idle", "since": jiff::Timestamp::from_millisecond(since).ok(),
                               "sessions": r.sessions, "drained": r.drain.is_some()}),
                    )
                    .await;
                }
            } else {
                if s.idle_told {
                    publish(
                        app,
                        tenant,
                        "node.idle",
                        &r.node,
                        format!("{} is working again", r.node),
                        json!({"node": r.node, "state": "busy", "sessions": r.sessions, "busy": r.busy}),
                    )
                    .await;
                }
                s.idle_since = None;
                s.idle_told = false;
            }
        }
    }
    if room_now {
        tell_waiters(app, tenant, &table, now).await;
    }
    Ok(())
}

/// Tell each session refused for room in the last hour which nodes have room for it now, once.
async fn tell_waiters(app: &App, tenant: &str, table: &[NodeRoom], now: i64) {
    let waiters: Vec<String> = {
        let mut w = app.links.room_waiters.lock().await;
        let mine: Vec<String> =
            w.iter().filter(|(t, _, at)| t == tenant && now - at < WAITER_TTL_MS).map(|(_, c, _)| c.clone()).collect();
        w.retain(|(t, _, at)| t != tenant && now - at < WAITER_TTL_MS);
        mine
    };
    for caller in waiters {
        let Some((tab, node)) = crate::route::split_target(&caller) else { continue };
        let rooms: Vec<String> = with_room(app, tenant, &caller, table, "")
            .await
            .iter()
            .take(5)
            .map(|r| room::room_words(&r.node, &r.limits, r.sessions, r.host.as_ref()))
            .collect();
        if rooms.is_empty() {
            continue;
        }
        let text = format!(
            "A start of yours was refused in the last hour because its node had no room. These have room now: {}. \
             Start, resume or hand off there with --on <node> (--to for a handoff), if you still need to.",
            rooms.join(", ")
        );
        let d = fleetlayer_protocol::link::DeliverRequest {
            name: String::new(),
            delivery_id: format!("room-{tenant}-{caller}-{now}"),
            deadline_ms: None,
            kind: fleetlayer_protocol::ext::DeliveryKind::Message,
            subkind: Some("room".into()),
            untrusted: false,
            from: fleetlayer_protocol::ext::From { label: "Fleetlayer's capacity check".into(), ..Default::default() },
            text,
            outside_data: false,
            untrusted_sender: false,
            queue: true,
            repeat_key: None,
            outside_token: None,
            address: None,
            usage_notice: false,
            child_last: None,
            session_rules: None,
        };
        if let Err(e) = crate::route::deliver(app, tenant, &format!("{tab}@{node}"), d).await {
            tracing::info!(%caller, "telling a session refused for room that there's room now: {}", e.message);
        }
    }
}

async fn publish(app: &App, tenant: &str, kind: &str, node: &str, summary: String, body: Value) {
    let e = fleetlayer_protocol::ext::Event {
        channel: CHANNEL.into(),
        kind: kind.into(),
        subject: Some(node.into()),
        at: jiff::Timestamp::now(),
        dedupe_key: Some(format!("{kind}:{node}:{}", jiff::Timestamp::now().as_millisecond())),
        summary,
        body,
    };
    if let Err(e) = crate::route::publish(app, tenant, e, "fleetlayer capacity").await {
        tracing::warn!(node, kind, "publishing a node's capacity event: {}", e.message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_macs_reading_is_found_by_the_node_that_published_it() {
        let now: jiff::Timestamp = "2026-12-04T10:00:00Z".parse().unwrap();
        let at = "2026-12-04T09:59:30Z";
        let old = "2026-12-04T09:00:00Z";
        let readings = vec![
            json!({"key": "nathans-macbook", "node": "mac", "at": at, "data": {"swapUsed": 1}}),
            json!({"key": "server", "node": "server", "at": at, "data": {"swapUsed": 2}}),
            json!({"key": "stale", "node": "stale", "at": old, "data": {"swapUsed": 3}}),
        ];
        let machines: HashMap<String, String> =
            [("mac", "mac"), ("mac-agent", "mac"), ("server", "server"), ("stale", "stale")]
                .into_iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect();
        assert_eq!(host_of(&readings, &machines, "server", now).unwrap()["swapUsed"], 2);
        assert_eq!(host_of(&readings, &machines, "mac", now).unwrap()["swapUsed"], 1, "the node that published it");
        assert_eq!(host_of(&readings, &machines, "mac-agent", now).unwrap()["swapUsed"], 1, "another node on it");
        assert!(host_of(&readings, &machines, "stale", now).is_none(), "a stale reading isn't judged by");
        assert!(host_of(&readings, &machines, "nowhere", now).is_none());
    }
}
