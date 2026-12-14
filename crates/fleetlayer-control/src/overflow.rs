//! Which sessions may carry on on the overflow account (sc-12809, `docs/usage.md`, "An overflow account"). The
//! overflow account pays with extra usage, so it's money: no session uses it unless the person chose it, by name
//! (`fleetlayer session overflow <session> on`, which is `spend` on the session and asked of the person by default) or
//! for every session (`usage.overflow.sessions: all`).
//!
//! Each node hears its own choice as a `claude.overflow_sessions` reading keyed by its name, from the control plane
//! itself (`control-plane`): its ai-auth coordinator opens the overflow account, once the hub releases it, only to
//! those sessions. No node may publish that kind, so no agent can choose itself.

use std::collections::HashSet;
use std::sync::OnceLock;

use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};

use crate::App;
use crate::db::now_ms;

/// The kind of reading that tells a node which of its sessions may use the overflow account.
pub const KIND: &str = "claude.overflow_sessions";
/// The source the control plane's own readings go out as.
pub const SOURCE: &str = "control-plane";

/// `usage.overflow` in the control plane's settings.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Overflow {
    /// `sessions: all`: every session may carry on on the overflow account. Off (`none`) by default.
    pub all: bool,
    /// `away_cap`: the most it may spend an hour, in its currency, while nobody's at their desk
    /// ([`crate::overflow_cap`]). None by default.
    pub away_cap: Option<f64>,
    /// `presence_from`: the nodes whose presence readings count for the cap (the presence authority's). None by
    /// default, so the cap always applies.
    pub presence_from: Vec<String>,
}

static SETTINGS: OnceLock<Overflow> = OnceLock::new();

pub fn configure(o: Overflow) {
    let _ = SETTINGS.set(o);
}

pub(crate) fn settings() -> &'static Overflow {
    SETTINGS.get_or_init(Overflow::default)
}

/// The sessions chosen for the overflow account, across the tenant.
#[derive(Debug, Default)]
pub struct Chosen {
    all: bool,
    sessions: HashSet<(String, String)>,
}

impl Chosen {
    /// Whether the session `id` on `node` may carry on on the overflow account.
    pub fn has(&self, node: &str, id: &str) -> bool {
        self.all || self.sessions.contains(&(node.to_string(), id.to_string()))
    }
}

pub async fn chosen(app: &App, tenant: &str) -> anyhow::Result<Chosen> {
    let rows: Vec<(String, String)> = sqlx::query_as("SELECT node, session_id FROM session_overflow WHERE tenant = ?")
        .bind(tenant)
        .fetch_all(&app.db)
        .await?;
    // Over its cap while the person is away: closed to every session until they say carry on.
    if crate::overflow_cap::capped(app, tenant).await? {
        return Ok(Chosen::default());
    }
    Ok(Chosen { all: settings().all, sessions: rows.into_iter().collect() })
}

/// Whether a reading a node sent is one only the control plane may publish.
pub fn plane_only(kind: &str) -> bool {
    kind == KIND
}

/// Whether the node `to` may hear the control plane's reading `r`: its own choice only.
pub fn for_node(r: &Value, to: &str) -> bool {
    r["node"] == SOURCE && r["kind"] == KIND && r["key"] == to
}

/// Store this node's choice as a reading and send it to the node when it's subscribed. Called when it changes and
/// when the node links (the setting may have changed meanwhile).
pub async fn publish(app: &App, tenant: &str, node: &str) {
    if let Err(e) = try_publish(app, tenant, node).await {
        tracing::warn!(node, "telling a node which of its sessions may use the overflow account: {e}");
    }
}

async fn try_publish(app: &App, tenant: &str, node: &str) -> anyhow::Result<()> {
    let ids: Vec<String> =
        sqlx::query_scalar("SELECT session_id FROM session_overflow WHERE tenant = ? AND node = ? ORDER BY session_id")
            .bind(tenant)
            .bind(node)
            .fetch_all(&app.db)
            .await?;
    let at = jiff::Timestamp::now();
    let capped = crate::overflow_cap::capped(app, tenant).await?;
    let data = if capped {
        json!({"all": false, "sessions": [], "capped": true})
    } else {
        json!({"all": settings().all, "sessions": ids})
    };
    sqlx::query(
        "INSERT INTO readings (tenant, kind, key, node, at, data) VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT (tenant, kind, key, node) DO UPDATE SET at = excluded.at, data = excluded.data",
    )
    .bind(tenant)
    .bind(KIND)
    .bind(node)
    .bind(SOURCE)
    .bind(at.as_millisecond())
    .bind(data.to_string())
    .execute(&app.db)
    .await?;
    let subscribed = app
        .links
        .reading_kinds
        .lock()
        .await
        .get(&(tenant.to_string(), node.to_string()))
        .is_some_and(|kinds| kinds.iter().any(|k| k == KIND));
    if subscribed && let Some(peer) = app.links.peer(tenant, node).await {
        let r = json!({"kind": KIND, "key": node, "node": SOURCE, "at": at.to_string(), "data": data});
        peer.notify(l::method::READING_UPDATE, &json!({"readings": [r]}));
    }
    Ok(())
}

/// `link/session_overflow`: turn the overflow account on or off for a session. On is `spend` on the session, whoever
/// asks (itself included): it's the person's money. Off is the session itself, or `close` on it.
pub async fn set(
    app: &App,
    tenant: &str,
    from_node: &str,
    mut r: l::SessionOverflow,
) -> Result<l::SessionOverflowed, RpcError> {
    let crate::pausing::Named { node, id, tab, caller, itself, target, shown, sealed } = crate::pausing::named(
        app,
        tenant,
        from_node,
        &r.caller,
        r.caller_session_id.as_deref(),
        &r.to,
        r.address.take(),
    )
    .await?;
    let verb = match (r.on, itself) {
        (true, _) => Some("spend"),
        (false, false) => Some("close"),
        (false, true) => None,
    };
    if let Some(verb) = verb
        && let Err(e) = crate::authz::check_why(app, tenant, &caller, verb, &target, r.justification.as_deref()).await
    {
        return Err(if sealed { crate::route::masked(app, tenant, &caller, &node, &id, e).await } else { e });
    }
    let db = |e: sqlx::Error| RpcError::internal(anyhow::Error::from(e));
    if r.on {
        sqlx::query(
            "INSERT INTO session_overflow (tenant, node, session_id, set_by, at) VALUES (?, ?, ?, ?, ?)
             ON CONFLICT (tenant, node, session_id) DO UPDATE SET set_by = excluded.set_by, at = excluded.at",
        )
        .bind(tenant)
        .bind(&node)
        .bind(&id)
        .bind(&caller)
        .bind(now_ms())
        .execute(&app.db)
        .await
        .map_err(db)?;
    } else {
        sqlx::query("DELETE FROM session_overflow WHERE tenant = ? AND node = ? AND session_id = ?")
            .bind(tenant)
            .bind(&node)
            .bind(&id)
            .execute(&app.db)
            .await
            .map_err(db)?;
    }
    tracing::info!(session = %shown, by = %caller, on = r.on, "overflow account for a session");
    publish(app, tenant, &node).await;
    // A paused session it now lets carry on, or one it no longer does, at once rather than within the minute.
    if let Err(e) = crate::pausing::check(app, tenant, now_ms()).await {
        tracing::warn!("the usage pause check after an overflow change failed: {e}");
    }
    Ok(l::SessionOverflowed { node, session_id: id, tab, on: r.on, all: settings().all })
}

#[cfg(test)]
#[path = "overflow_tests.rs"]
mod tests;
