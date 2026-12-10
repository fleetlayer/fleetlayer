//! A node that isn't linked but answered moments ago is reconnecting, not offline (sc-11938).

use std::time::Duration;

use fleetlayer_protocol::rpc::RpcError;

use crate::App;
use crate::db;

/// How recently a node that isn't linked must have answered to count as reconnecting (a restart of the plane or of the
/// node, often one a deploy makes) rather than offline (sc-11938).
pub(super) const RELINKING_MS: i64 = 120_000;
/// The longest a message waits for a reconnecting node to link again.
pub(super) const RELINK_WAIT: Duration = Duration::from_secs(15);

/// The link of a node that isn't linked now, waited for up to `wait` when it's reconnecting (it answered within
/// [`RELINKING_MS`]): a send during a restart is delivered once the node is back, instead of being told it's offline.
/// Err with what to tell the sender: offline, or reconnecting and not back yet.
pub(super) async fn relinked(
    app: &App,
    tenant: &str,
    node: &str,
    last_seen: Option<i64>,
    wait: Duration,
) -> Result<fleetlayer_plugin::Peer, String> {
    let ago = last_seen.map(|t| db::now_ms() - t).filter(|ago| *ago <= RELINKING_MS);
    let Some(ago) = ago else { return Err("is offline".into()) };
    let mut changed = app.links.fleet_changed.subscribe();
    let until = tokio::time::Instant::now() + wait;
    loop {
        if let Some(peer) = app.links.peer(tenant, node).await {
            return Ok(peer);
        }
        // A node linking touches the fleet; anything else that does just looks again.
        if !matches!(tokio::time::timeout_at(until, changed.changed()).await, Ok(Ok(()))) {
            break;
        }
    }
    Err(format!(
        "is reconnecting (it answered {}s ago: the control plane or the node restarted) and isn't back yet; try again in a \
         minute",
        (ago / 1000).max(1)
    ))
}

/// `node`'s link for something sent to `what` there: at once when it's linked, else waited for up to `wait` while it's
/// reconnecting ([`relinked`]). Refused as offline or reconnecting, or as no such node (with names it likely meant).
pub(super) async fn node_peer(
    app: &App,
    tenant: &str,
    node: &str,
    wait: Duration,
    what: &str,
) -> Result<fleetlayer_plugin::Peer, RpcError> {
    if let Some(peer) = app.links.peer(tenant, node).await {
        return Ok(peer);
    }
    let rows = db::nodes(&app.db, tenant).await.map_err(RpcError::internal)?;
    let Some(row) = rows.iter().find(|n| n.name == node) else {
        let known: Vec<String> = rows.into_iter().map(|n| n.name).collect();
        return Err(RpcError::no_such(&format!("no node named '{node}'"), super::suggest_nodes(&known, node)));
    };
    relinked(app, tenant, node, row.last_seen_at, wait)
        .await
        .map_err(|why| RpcError::not_here(format!("node {node} {why}, so {what} can't be reached now")))
}
