//! What stays behind when a machine changes hands (sc-10257). Handing a machine over (`invite add --node`, `node
//! owner`) moves its owner and nothing else: the node's token, and everything the previous owner's sessions left in
//! its Unix user's home (transcripts, sign-ins to Claude, Codex and GitHub, secrets, files), stay on the machine, and
//! its past sessions count as the new owner's. The control plane can't clean a machine, so it says so to whoever hands
//! it over, while they still can. And an admin invite made before anyone has signed up hands over more than its
//! `--node`s: whoever redeems it first owns every machine nobody owns ([`crate::people::give_ownerless_to_first`]).

use crate::db::Db;
use crate::people::{Owner, owner_of_node};

/// What the person handing `node` (of `tenant`) to `to` (a name to show, and the owner when there is one yet) should
/// know first, if anything: a previous owner, or sessions recorded there.
pub async fn left_behind(
    db: &Db,
    tenant: &str,
    node: &str,
    (to, owner): (&str, Option<&Owner>),
) -> anyhow::Result<Option<String>> {
    let before = owner_of_node(db, tenant, node).await?;
    if owner.is_some() && before.as_ref() == owner {
        return Ok(None);
    }
    let sessions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sessions WHERE tenant = ? AND node = ?")
        .bind(tenant)
        .bind(node)
        .fetch_one(db)
        .await?;
    let whose = match &before {
        Some(o) => format!("{}'s", shown(db, tenant, o).await?),
        None if sessions > 0 => "Its earlier sessions'".to_string(),
        None => return Ok(None),
    };
    Ok(Some(format!(
        "{node} changes hands with nothing else: {whose} transcripts, sign-ins (Claude, Codex, GitHub), secrets and \
         files stay in its home, its token stays the same, and its {sessions} recorded sessions now count as {to}'s. \
         Before {to} uses it, clean up that home (or give them a Unix user of their own) and rotate its token: \
         fleetlayer-control node rotate-token {node}"
    )))
}

/// An owner as people know them: a person by their handle here.
async fn shown(db: &Db, tenant: &str, o: &Owner) -> anyhow::Result<String> {
    let Owner::Person(id) = o else { return Ok(o.stored()) };
    let handle: Option<String> = sqlx::query_scalar("SELECT handle FROM members WHERE tenant = ? AND person = ?")
        .bind(tenant)
        .bind(id)
        .fetch_optional(db)
        .await?;
    Ok(handle.unwrap_or_else(|| id.clone()))
}

/// The warning for an admin invite made before any admin who signs in exists: it hands over every machine nobody owns.
pub async fn first_admin(db: &Db, tenant: &str, handle: &str, role: &str) -> anyhow::Result<Option<String>> {
    if role != "admin" {
        return Ok(None);
    }
    let admins: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM members m JOIN people p ON p.id = m.person
         WHERE m.tenant = ? AND m.removed_at IS NULL AND p.sign_in != 0 AND m.role = 'admin'",
    )
    .bind(tenant)
    .fetch_one(db)
    .await?;
    let nodes: Vec<String> =
        sqlx::query_scalar("SELECT name FROM nodes WHERE tenant = ? AND owner IS NULL ORDER BY name")
            .bind(tenant)
            .fetch_all(db)
            .await?;
    if admins > 0 || nodes.is_empty() {
        return Ok(None);
    }
    Ok(Some(format!(
        "Nobody here has signed up yet, so whoever redeems the first admin invite owns every machine without an owner: \
         {}. If that shouldn't be {handle}, sign up first yourself, or give those machines owners (node owner).",
        nodes.join(", ")
    )))
}

#[cfg(test)]
#[path = "handover_tests.rs"]
mod tests;
