//! Room on a node for one more session (`fleetlayer_protocol::room`, `capacity:` in node.yaml): each linked node's
//! limits from its `link/hello`, its sessions as last pushed, and its machine's newest `capacity.host` reading. A start,
//! resume or handoff onto a full node is refused before anything is asked or an approval spent, naming the nodes the
//! caller may start on that have room.

use std::collections::HashMap;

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
}

impl NodeRoom {
    pub fn full(&self) -> Option<String> {
        room::full(&self.limits, self.sessions, self.host.as_ref())
    }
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
    let mut counts: HashMap<String, usize> = HashMap::new();
    for (node, s) in db::sessions(&app.db, tenant).await? {
        if live(&s) {
            *counts.entry(node).or_default() += 1;
        }
    }
    let readings = crate::readings::latest(&app.db, tenant, &[CAPACITY_KIND.to_string()]).await?;
    let now = jiff::Timestamp::now();
    let mut out: Vec<NodeRoom> = online
        .iter()
        .map(|n| {
            let key = (tenant.to_string(), n.clone());
            NodeRoom {
                node: n.clone(),
                limits: limits.get(&key).cloned().unwrap_or_default(),
                sessions: counts.get(n).copied().unwrap_or(0),
                host: host_of(&readings, &machines, n, now).cloned(),
                has_harness: harnesses.get(&key).is_some_and(|h| !h.is_empty()),
            }
        })
        .collect();
    out.sort_by(|a, b| a.node.cmp(&b.node));
    Ok(out)
}

/// Refused when `node` is full: why, and the nodes `caller` may start on that have room, emptiest first.
pub async fn check(app: &App, tenant: &str, caller: &str, node: &str) -> Result<(), RpcError> {
    // Most nodes set no limits: nothing to look up.
    let limits = app.links.capacity.lock().await.get(&(tenant.to_string(), node.to_string())).cloned();
    if limits.as_ref().is_none_or(Limits::is_empty) {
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

/// For the fleet listing: a node's limits, and whether it's full now.
pub fn listing(r: &NodeRoom) -> Value {
    json!({"limits": r.limits, "sessions": r.sessions, "full": r.full()})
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
