//! Messages between two nodes, asked once per pair (sc-11020): on a fleet that keeps Fleetlayer's default `ask:`, the
//! first message from a session on one node to a session on another waits for the person, and their Allow covers
//! every session on the first node messaging every session on the second, now and later, while it's used.
//!
//! The approval is keyed by the two nodes as the control plane knows them, never by their names alone: its target
//! carries a hash of each node's name, when it joined and its signing key, so a node removed and joined again under
//! the same name, or one whose key changed, doesn't inherit an Allow given to the one before.

use sqlx::Row;

use crate::App;

/// One node as the plane knows it: its name, when it joined and its signing key ("" before it sent one).
async fn identity(app: &App, tenant: &str, node: &str) -> anyhow::Result<String> {
    let row = sqlx::query("SELECT created_at, COALESCE(sign_key, '') FROM nodes WHERE tenant = ? AND name = ?")
        .bind(tenant)
        .bind(node)
        .fetch_optional(&app.db)
        .await?;
    Ok(match row {
        Some(r) => format!("{node}|{}|{}", r.get::<i64, _>(0), r.get::<String, _>(1)),
        // Not one of this tenant's nodes: its name is all there is, and nothing of another tenant's nodes goes in.
        None => format!("{node}||"),
    })
}

/// The approval a message from `who` to `target` is asked under: (subject, target), `*@<from>` and
/// `*@<to>#<pair>`, the pair's hash naming both nodes' identities.
pub async fn keyed(app: &App, tenant: &str, who: &str, target: &str) -> anyhow::Result<(String, String)> {
    use sha2::Digest;
    let node = |s: &str| s.rsplit_once('@').map(|(_, n)| n.to_string()).unwrap_or_default();
    let (from, to) = (node(who), node(target));
    let pair = format!("{}\n{}", identity(app, tenant, &from).await?, identity(app, tenant, &to).await?);
    let hash = hex::encode(&sha2::Sha256::digest(pair.as_bytes())[..8]);
    Ok((format!("*@{from}"), format!("*@{to}#{hash}")))
}

/// What an ask about `who` doing `verb` to `target` is held under, as (subject, target, per pair): the two nodes for a
/// message asked once per pair, else `who` and the target as asked. None when it isn't asked at all: a message per pair
/// that's `exempt`, a reply or a child's word to its parent as the plane recorded them.
pub async fn held(
    app: &App,
    tenant: &str,
    (policy, scope): (&crate::policy::Compiled, crate::policy::Scope<'_>),
    (who, verb, target): (&str, &str, &str),
    exempt: bool,
) -> anyhow::Result<Option<(String, String, bool)>> {
    if !policy.asks_per_pair(Some(scope), who, verb, target) {
        return Ok(Some((who.to_string(), crate::policy::approval_target(target), false)));
    }
    if exempt {
        return Ok(None);
    }
    let (subject, held) = keyed(app, tenant, who, target).await?;
    Ok(Some((subject, held, true)))
}

/// Forget the pairs a removed node was in (`db::remove_node`): they could never match again, and a list of approvals the
/// person revokes from shows only ones that still hold.
pub async fn forget_node(db: &crate::db::Db, tenant: &str, node: &str) -> anyhow::Result<()> {
    let (from, into) = (format!("*@{node}"), format!("*@{node}#"));
    sqlx::query(
        "DELETE FROM approvals WHERE tenant = ? AND verb = 'message'
           AND (subject = ? OR substr(target, 1, length(?)) = ?)",
    )
    .bind(tenant)
    .bind(&from)
    .bind(&into)
    .bind(&into)
    .execute(db)
    .await?;
    Ok(())
}

/// What the person is asked: who wants to message whom, and all that an Allow lets through.
pub fn detail(who: &str, target: &str, hold_ms: i64) -> String {
    let node = |s: &str| s.rsplit_once('@').map(|(_, n)| n.to_string()).unwrap_or_default();
    let (from, to) = (node(who), node(target));
    let tab = |s: &str| s.rsplit_once('@').map(|(t, _)| t.to_string()).unwrap_or_default();
    let first = format!("{} on {from} wants to message {} on {to}.", tab(who), tab(target));
    if hold_ms == crate::policy::ONCE {
        return format!("{first} Allowing it lets this one message through.");
    }
    let days = (hold_ms / 86_400_000).max(1);
    let days = if days == 1 { "a day".to_string() } else { format!("{days} days") };
    format!(
        "{first} Allowing it lets every session on {from} message every session on {to}, now and later, for {days}, \
         renewed while it's used. Revoke it in Approvals."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ask_says_who_whom_and_all_it_lets_through() {
        assert_eq!(
            detail("planning@laptop", "review@server", 30 * 86_400_000),
            "planning on laptop wants to message review on server. Allowing it lets every session on laptop message \
             every session on server, now and later, for 30 days, renewed while it's used. Revoke it in Approvals."
        );
    }
}
