//! A node's token after `node add` (sc-8724, `docs/guides/recreated-machines.md`):
//!
//! - **Join tokens.** `fleetlayer admin node join-token <name>` makes a one-time `flj_` token that lasts an hour (at
//!   most a day). A fresh box trades it once, at `POST /v1/nodes/join`, for its own node token and pins its key in the
//!   same call, so nothing long-lived goes in its cloud-init or image. Every refusal looks the same.
//! - **Rotation.** `node rotate-token <name>` asks for a new token. The control plane sends it to the node over its
//!   link; the node writes it and confirms, and only then is the old one dropped. Until it confirms, the node may link
//!   with either, and the one it uses wins. `--print` instead replaces it at once and prints it.
//! - **The enrolment.** The sign-in service pins a node's workload key to the node's enrolment (`enrolment`): adding
//!   the node or a join makes a new one (a new machine, so a person confirms its key again); a rotation keeps it.
//!
//! Tokens never appear in logs, errors or events.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use fleetlayer_protocol::link as l;
use serde_json::json;
use sqlx::Row;

use crate::App;
use crate::db::{self, Db, hash, new_secret, now_ms};

/// What every join token starts with (a node token starts `fln_`).
pub const JOIN_PREFIX: &str = "flj_";
/// How long a join token may last (`--for`, an hour unless asked otherwise).
pub const JOIN_MIN_MS: i64 = 60_000;
pub const JOIN_MAX_MS: i64 = 86_400_000;
/// A rotation not confirmed within this long is reported as timed out.
pub const ROTATE_TIMEOUT_MS: i64 = 5 * 60_000;
/// How often the control plane looks for rotations to send.
const EVERY: Duration = Duration::from_secs(2);
/// Join attempts a minute from one address, and from anywhere.
const JOINS_PER_SOURCE: usize = 10;
const JOINS_PER_MINUTE: usize = 120;

/// The one answer to a join that doesn't work, whatever the reason.
pub const REFUSED: &str = "that join token doesn't work: it's unknown, used, expired, or for a node that's gone. Ask \
                           the operator for a new one (fleetlayer admin node join-token <name>)";

/// The digest a node's enrolment was derived from before it had its own (`nodes.enrolment` NULL).
pub fn enrolment_digest(token_hash: &str) -> String {
    use sha2::Digest;
    hex::encode(&sha2::Sha256::digest(format!("fleetlayer node enrolment\n{token_hash}").as_bytes())[..16])
}

/// The node's enrolment, or None when there's no such node.
pub async fn enrolment(db: &Db, tenant: &str, node: &str) -> anyhow::Result<Option<String>> {
    let row = sqlx::query("SELECT token_hash, enrolment FROM nodes WHERE tenant = ? AND name = ?")
        .bind(tenant)
        .bind(node)
        .fetch_optional(db)
        .await?;
    Ok(row.map(|r| r.get::<Option<String>, _>(1).unwrap_or_else(|| enrolment_digest(&r.get::<String, _>(0)))))
}

/// A new enrolment, for a node added or joined.
pub fn new_enrolment() -> String {
    db::new_id() + &db::new_id()
}

/// Make a join token for `node` (which must exist), lasting `for_ms`: shown once. It replaces any unused one.
pub async fn join_token(db: &Db, tenant: &str, node: &str, for_ms: i64, by: &str) -> anyhow::Result<String> {
    join_token_for(db, tenant, node, for_ms, by, None).await
}

/// [`join_token`], bound to `key` when given: only a node that proves it holds that key can trade it (sc-9206).
pub async fn join_token_for(
    db: &Db,
    tenant: &str,
    node: &str,
    for_ms: i64,
    by: &str,
    key: Option<&str>,
) -> anyhow::Result<String> {
    if let Some(k) = key {
        anyhow::ensure!(valid_public_key(k), "that isn't a node key (age1...)");
        // Two nodes never share a key: they'd share what's sealed to it, and the machine: grants with it.
        let elsewhere: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM nodes WHERE tenant = ? AND public_key = ? AND name != ?)")
                .bind(tenant)
                .bind(k)
                .bind(node)
                .fetch_one(db)
                .await?;
        anyhow::ensure!(!elsewhere, "that key is another node's");
    }
    anyhow::ensure!(
        (JOIN_MIN_MS..=JOIN_MAX_MS).contains(&for_ms),
        "a join token lasts from a minute to a day (--for 1m to 24h)"
    );
    let exists = sqlx::query("SELECT 1 FROM nodes WHERE tenant = ? AND name = ?")
        .bind(tenant)
        .bind(node)
        .fetch_optional(db)
        .await?
        .is_some();
    anyhow::ensure!(exists, "no node called {node}: add it first (fleetlayer admin node add {node} --join-token)");
    let token = format!("{JOIN_PREFIX}{}", new_secret());
    let now = now_ms();
    let mut tx = db.begin().await?;
    sqlx::query("DELETE FROM join_tokens WHERE tenant = ? AND node = ? AND used_at IS NULL")
        .bind(tenant)
        .bind(node)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO join_tokens (tenant, node, token_hash, created_at, expires_at, created_by, public_key)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(tenant)
    .bind(node)
    .bind(hash(&token))
    .bind(now)
    .bind(now + for_ms)
    .bind(by)
    .bind(key)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(token)
}

/// How long a join token from `join_at_start` lasts once it's added.
pub const JOIN_AT_START_MS: i64 = JOIN_MAX_MS;

/// `join_at_start` in control.yaml: each node that doesn't exist yet is added, with no owner and none of its agents
/// admitted, and with a one-time join token whose SHA-256 (hex) is in the file, lasting a day. A node that exists and
/// has joined is left alone, so a restart never undoes a node's own token or a rotation; one that exists and has never
/// joined gets its unused token renewed for another day (it may have been stopped past the first). A token adds its
/// node once: a node removed after that isn't added again with it. A missing file adds nothing (a warning): the node
/// waits, and the control plane runs. Returns the nodes added.
pub async fn join_at_start(
    app: &App,
    tenant: &str,
    nodes: &[(String, std::path::PathBuf)],
) -> anyhow::Result<Vec<String>> {
    let mut added = vec![];
    for (node, file) in nodes {
        let text = match std::fs::read_to_string(file) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                tracing::warn!(node = %node, file = %file.display(), "join_at_start: no token hash, so the node isn't added");
                continue;
            }
            Err(e) => anyhow::bail!("join_at_start: reading {node}'s token hash {}: {e}", file.display()),
        };
        let token_hash = text.trim().to_ascii_lowercase();
        anyhow::ensure!(
            token_hash.len() == 64 && token_hash.bytes().all(|b| b.is_ascii_hexdigit()),
            "join_at_start: {} holds no SHA-256 (64 hex digits) for {node}",
            file.display()
        );
        let now = now_ms();
        let joined: Option<bool> =
            sqlx::query_scalar("SELECT public_key IS NOT NULL FROM nodes WHERE tenant = ? AND name = ?")
                .bind(tenant)
                .bind(node)
                .fetch_optional(&app.db)
                .await?;
        match joined {
            Some(true) => continue,
            Some(false) => {
                let renewed = sqlx::query(
                    "UPDATE join_tokens SET expires_at = ? WHERE tenant = ? AND node = ? AND token_hash = ? AND used_at IS NULL",
                )
                .bind(now + JOIN_AT_START_MS)
                .bind(tenant)
                .bind(node)
                .bind(&token_hash)
                .execute(&app.db)
                .await?
                .rows_affected();
                if renewed > 0 {
                    tracing::info!(node = %node, "join_at_start: the node hasn't joined yet, its join token renewed for a day");
                }
                continue;
            }
            None => {}
        }
        let mut tx = app.db.begin().await?;
        let fresh = sqlx::query(
            "INSERT INTO start_joins (tenant, token_hash, node, added_at) VALUES (?, ?, ?, ?) ON CONFLICT DO NOTHING",
        )
        .bind(tenant)
        .bind(&token_hash)
        .bind(node)
        .bind(now)
        .execute(&mut *tx)
        .await?
        .rows_affected()
            > 0;
        if !fresh {
            tracing::warn!(node = %node, "join_at_start: this token added the node once already and the node was removed since, so it isn't added again; give it a new token to add it");
            continue;
        }
        tx.commit().await?;
        // The node's own token is a random one nobody knows: it gets its real one by trading the join token.
        db::enrol(&app.db, tenant, node).await?;
        crate::people::node_enrolled(&app.db, tenant, node, "control.yaml").await?;
        sqlx::query(
            "INSERT INTO join_tokens (tenant, node, token_hash, created_at, expires_at, created_by, public_key)
             VALUES (?, ?, ?, ?, ?, ?, NULL)",
        )
        .bind(tenant)
        .bind(node)
        .bind(&token_hash)
        .bind(now)
        .bind(now + JOIN_AT_START_MS)
        .bind("control.yaml")
        .execute(&app.db)
        .await?;
        announce(app, tenant, "node.added", node, format!("{node} was added from join_at_start, waiting to join"))
            .await;
        added.push(node.clone());
    }
    Ok(added)
}

/// A join that worked: whose node, its new token (shown once), and who made the join token.
pub struct Joined {
    pub tenant: String,
    pub node: String,
    pub token: String,
    pub made_by: String,
}

/// Whether `key` reads as a node's public key (an age X25519 recipient, as a node's hello names it).
pub fn valid_public_key(key: &str) -> bool {
    key.starts_with("age1")
        && (50..=100).contains(&key.len())
        && key.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
}

/// Trade join token `join` for the node's own token, pinning `public_key`, from address `from`. None for any token
/// that doesn't work (unknown, used, expired, or its node removed): the join token is spent either way.
#[cfg(test)]
pub async fn redeem(db: &Db, join: &str, public_key: &str, from: &str) -> anyhow::Result<Option<Joined>> {
    Ok(match redeem_proven(db, join, public_key, None, from).await? {
        Redeemed::Joined(j) => Some(j),
        _ => None,
    })
}

/// What a join came to.
pub enum Redeemed {
    Joined(Joined),
    /// The node is a provisioned machine presenting the key already pinned for it, without a proof: a nonce sealed to
    /// that key (armored age), bound to this join token for five minutes. The token isn't spent.
    Challenge(String),
    Refused,
}

/// How long a join challenge holds.
const CHALLENGE_MS: i64 = 5 * 60_000;

/// [`redeem`], with the provisioned machines' proof (sc-9206): a node a provisioner made that joins with the key the
/// control plane already pinned for it (a machine resumed from its snapshot, its keys put back) keeps its enrolment
/// once it proves it holds that key, by opening a nonce sealed to it ([`Redeemed::Challenge`], then `proof`). A join
/// with another key resets the enrolment, as every other join does. A wrong proof spends the token.
pub async fn redeem_proven(
    db: &Db,
    join: &str,
    public_key: &str,
    proof: Option<&str>,
    from: &str,
) -> anyhow::Result<Redeemed> {
    if !join.starts_with(JOIN_PREFIX) || !valid_public_key(public_key) {
        return Ok(Redeemed::Refused);
    }
    let now = now_ms();
    let mut tx = db.begin().await?;
    let row = sqlx::query(
        "SELECT tenant, node, created_by, public_key FROM join_tokens
         WHERE token_hash = ? AND used_at IS NULL AND expires_at > ?",
    )
    .bind(hash(join))
    .bind(now)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else { return Ok(Redeemed::Refused) };
    let (tenant, node, made_by): (String, String, String) = (row.get(0), row.get(1), row.get(2));
    let bound: Option<String> = row.get(3);
    // A token bound to a key, presented with another: someone else has it. It's spent, so the machine's own join
    // fails too and its provisioner hears of it.
    if bound.as_deref().is_some_and(|k| k != public_key) {
        spend_join(&mut tx, join, now, from).await?;
        tx.commit().await?;
        return Ok(Redeemed::Refused);
    }
    let pinned_machine: bool = sqlx::query(
        "SELECT 1 FROM provisioned_nodes p JOIN nodes n ON n.tenant = p.tenant AND n.name = p.node
         WHERE p.tenant = ? AND p.node = ? AND n.public_key = ?",
    )
    .bind(&tenant)
    .bind(&node)
    .bind(public_key)
    .fetch_optional(&mut *tx)
    .await?
    .is_some();
    let mut keep_enrolment = false;
    // A key presented is only a claim: the node proves it holds it before a pinned machine keeps its enrolment, or a
    // bound token is traded.
    if pinned_machine || bound.is_some() {
        match proof {
            None => {
                sqlx::query("DELETE FROM join_challenges WHERE expires_at <= ?").bind(now).execute(&mut *tx).await?;
                // One challenge per token while it holds: asking again gets the same one, so whoever else holds the
                // token can't keep replacing the nonce the machine is opening.
                let held: Option<String> = sqlx::query_scalar(
                    "SELECT sealed FROM join_challenges WHERE token_hash = ? AND expires_at > ? AND sealed IS NOT NULL",
                )
                .bind(hash(join))
                .bind(now)
                .fetch_optional(&mut *tx)
                .await?;
                if let Some(sealed) = held {
                    tx.commit().await?;
                    return Ok(Redeemed::Challenge(sealed));
                }
                let nonce = new_secret();
                let sealed = seal_to(public_key, nonce.as_bytes())?;
                sqlx::query(
                    "INSERT INTO join_challenges (token_hash, nonce_hash, expires_at, sealed) VALUES (?, ?, ?, ?)
                     ON CONFLICT (token_hash) DO UPDATE SET nonce_hash = excluded.nonce_hash,
                       expires_at = excluded.expires_at, sealed = excluded.sealed",
                )
                .bind(hash(join))
                .bind(hash(&nonce))
                .bind(now + CHALLENGE_MS)
                .bind(&sealed)
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;
                return Ok(Redeemed::Challenge(sealed));
            }
            Some(p) => {
                let ok = sqlx::query(
                    "DELETE FROM join_challenges WHERE token_hash = ? AND nonce_hash = ? AND expires_at > ? RETURNING 1",
                )
                .bind(hash(join))
                .bind(hash(p.trim()))
                .bind(now)
                .fetch_optional(&mut *tx)
                .await?
                .is_some();
                if !ok {
                    spend_join(&mut tx, join, now, from).await?;
                    tx.commit().await?;
                    return Ok(Redeemed::Refused);
                }
                keep_enrolment = pinned_machine;
            }
        }
    }
    let spent =
        sqlx::query("UPDATE join_tokens SET used_at = ?, used_from = ? WHERE token_hash = ? AND used_at IS NULL")
            .bind(now)
            .bind(from)
            .bind(hash(join))
            .execute(&mut *tx)
            .await?;
    if spent.rows_affected() != 1 {
        return Ok(Redeemed::Refused);
    }
    if keep_enrolment {
        freeze_enrolment(&mut tx, &tenant, &node).await?;
    }
    let token = format!("fln_{}", new_secret());
    // A join with a new key brings a new post-quantum key too (sc-9362): the pin is dropped, and the node's next link
    // pins the one it presents. A join with the same key (a machine resumed with its kept keys) keeps its pin. SET
    // reads the row as it was, so `public_key` here is the key before this join.
    // Its sign key's pin is dropped by every join (sc-10329): a join token is the admin's word to enrol the machine
    // again, as `node add` is, and anyone holding one could already join with a key of its own and drop every pin.
    // Its next link pins the sign key it presents; the old one stays in `node_sign_keys` for `audit verify`. Whether it
    // proved its sign key goes too (sc-10343), so a build from before proofs, or one that lost its key, links again.
    let replaced = sqlx::query(
        "UPDATE nodes SET token_hash = ?, public_key = ?, enrolment = COALESCE(?, enrolment), pending_token_hash = NULL,
           pq_public_key = CASE WHEN public_key = ? THEN pq_public_key ELSE NULL END, sign_key = NULL,
           sign_key_proven = 0
         WHERE tenant = ? AND name = ?",
    )
    .bind(hash(&token))
    .bind(public_key)
    .bind((!keep_enrolment).then(new_enrolment))
    .bind(public_key)
    .bind(&tenant)
    .bind(&node)
    .execute(&mut *tx)
    .await?;
    if replaced.rows_affected() != 1 {
        // The node was removed since: the join token stays spent.
        tx.commit().await?;
        return Ok(Redeemed::Refused);
    }
    // A paused machine that joins again is running: its suspension ends.
    sqlx::query("UPDATE provisioned_nodes SET suspended_at = NULL WHERE tenant = ? AND node = ?")
        .bind(&tenant)
        .bind(&node)
        .execute(&mut *tx)
        .await?;
    end_rotations(&mut tx, &tenant, &node, "failed", Some("the node joined again with a join token")).await?;
    tx.commit().await?;
    Ok(Redeemed::Joined(Joined { tenant, node, token, made_by }))
}

/// Mark join token `join` used, whatever comes of the join.
async fn spend_join(tx: &mut sqlx::SqliteConnection, join: &str, now: i64, from: &str) -> anyhow::Result<()> {
    sqlx::query("UPDATE join_tokens SET used_at = ?, used_from = ? WHERE token_hash = ?")
        .bind(now)
        .bind(from)
        .bind(hash(join))
        .execute(tx)
        .await?;
    Ok(())
}

/// Seal `plain` to a node's age key, armored.
fn seal_to(public_key: &str, plain: &[u8]) -> anyhow::Result<String> {
    use std::io::Write;
    use std::str::FromStr;
    #[allow(
        deprecated,
        reason = "age's classic X25519 keys, deprecated in favour of post-quantum ones: the node's classic key is what the control plane pins; this seals a five-minute nonce"
    )]
    let to = age::x25519::Recipient::from_str(public_key).map_err(|e| anyhow::anyhow!("bad key: {e}"))?;
    let enc = age::Encryptor::with_recipients(std::iter::once(&to as &dyn age::Recipient))
        .map_err(|e| anyhow::anyhow!("sealing: {e}"))?;
    let mut out = vec![];
    let armor = age::armor::ArmoredWriter::wrap_output(&mut out, age::armor::Format::AsciiArmor)?;
    let mut w = enc.wrap_output(armor)?;
    w.write_all(plain)?;
    w.finish()?.finish()?;
    Ok(String::from_utf8(out)?)
}

pub(crate) async fn end_rotations(
    tx: &mut sqlx::SqliteConnection,
    tenant: &str,
    node: &str,
    state: &str,
    problem: Option<&str>,
) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE token_rotations SET state = ?, finished_at = ?, problem = ?
         WHERE tenant = ? AND node = ? AND state IN ('pending', 'sent', 'timed_out')",
    )
    .bind(state)
    .bind(now_ms())
    .bind(problem)
    .bind(tenant)
    .bind(node)
    .execute(tx)
    .await?;
    Ok(())
}

/// Keep the enrolment the node has now before its token changes, so a rotation keeps it.
async fn freeze_enrolment(tx: &mut sqlx::SqliteConnection, tenant: &str, node: &str) -> anyhow::Result<()> {
    let row = sqlx::query("SELECT token_hash, enrolment FROM nodes WHERE tenant = ? AND name = ?")
        .bind(tenant)
        .bind(node)
        .fetch_optional(&mut *tx)
        .await?;
    if let Some(r) = row
        && r.get::<Option<String>, _>(1).is_none()
    {
        sqlx::query("UPDATE nodes SET enrolment = ? WHERE tenant = ? AND name = ?")
            .bind(enrolment_digest(&r.get::<String, _>(0)))
            .bind(tenant)
            .bind(node)
            .execute(&mut *tx)
            .await?;
    }
    Ok(())
}

/// A rotation's state: `pending`, `sent`, `done`, `timed_out` or `failed`, and why it didn't finish.
#[derive(Debug, Clone, PartialEq)]
pub struct Rotation {
    pub requested_at: i64,
    pub state: String,
    pub problem: Option<String>,
}

/// Ask for a rotation of `node`'s token, which the control plane sends when the node is linked. Refused while one sent
/// earlier waits for the node.
pub async fn request_rotation(db: &Db, tenant: &str, node: &str, by: &str) -> anyhow::Result<i64> {
    let exists = sqlx::query("SELECT 1 FROM nodes WHERE tenant = ? AND name = ?")
        .bind(tenant)
        .bind(node)
        .fetch_optional(db)
        .await?
        .is_some();
    anyhow::ensure!(exists, "no node called {node}");
    if let Some(r) = latest(db, tenant, node).await?
        && matches!(r.state.as_str(), "sent" | "timed_out")
        && pending_hash(db, tenant, node).await?.is_some()
    {
        anyhow::bail!(
            "a rotation sent to {node} at {} isn't confirmed yet: it ends when the node links again. To cut the node \
             off and print a new token now, use --print",
            when(r.requested_at)
        );
    }
    let now = now_ms();
    let mut tx = db.begin().await?;
    end_rotations(&mut tx, tenant, node, "failed", Some("replaced by a newer rotation")).await?;
    sqlx::query(
        "INSERT INTO token_rotations (tenant, node, requested_at, requested_by, state) VALUES (?, ?, ?, ?, 'pending')",
    )
    .bind(tenant)
    .bind(node)
    .bind(now)
    .bind(by)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(now)
}

/// The newest rotation of `node`'s token.
pub async fn latest(db: &Db, tenant: &str, node: &str) -> anyhow::Result<Option<Rotation>> {
    let row = sqlx::query(
        "SELECT requested_at, state, problem FROM token_rotations WHERE tenant = ? AND node = ?
         ORDER BY requested_at DESC LIMIT 1",
    )
    .bind(tenant)
    .bind(node)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|r| Rotation { requested_at: r.get(0), state: r.get(1), problem: r.get(2) }))
}

async fn pending_hash(db: &Db, tenant: &str, node: &str) -> anyhow::Result<Option<String>> {
    let row = sqlx::query("SELECT pending_token_hash FROM nodes WHERE tenant = ? AND name = ?")
        .bind(tenant)
        .bind(node)
        .fetch_optional(db)
        .await?;
    Ok(row.and_then(|r| r.get(0)))
}

/// Replace `node`'s token now (`--print`): the old one stops at once. Its enrolment stays.
pub async fn rotate_now(db: &Db, tenant: &str, node: &str) -> anyhow::Result<String> {
    let token = format!("fln_{}", new_secret());
    let mut tx = db.begin().await?;
    freeze_enrolment(&mut tx, tenant, node).await?;
    let n = sqlx::query("UPDATE nodes SET token_hash = ?, pending_token_hash = NULL WHERE tenant = ? AND name = ?")
        .bind(hash(&token))
        .bind(tenant)
        .bind(node)
        .execute(&mut *tx)
        .await?;
    anyhow::ensure!(n.rows_affected() == 1, "no node called {node}");
    end_rotations(&mut tx, tenant, node, "failed", Some("replaced at once with --print")).await?;
    tx.commit().await?;
    Ok(token)
}

/// The node a link's token belongs to: its own token, or one a rotation sent it (which then becomes its token). A
/// node that links with its old token while a rotation that timed out waits gives that rotation up.
pub async fn node_for_token(db: &Db, token: &str) -> anyhow::Result<Option<(String, String)>> {
    let h = hash(token);
    let row = sqlx::query(
        "SELECT tenant, name, token_hash = ? FROM nodes WHERE token_hash = ? OR pending_token_hash = ? LIMIT 1",
    )
    .bind(&h)
    .bind(&h)
    .bind(&h)
    .fetch_optional(db)
    .await?;
    let Some(r) = row else { return Ok(None) };
    let (tenant, name, current): (String, String, bool) = (r.get(0), r.get(1), r.get(2));
    let mut tx = db.begin().await?;
    if current {
        // The old token, with a rotation that timed out waiting: the node never wrote the new one.
        let stale = sqlx::query(
            "SELECT 1 FROM token_rotations WHERE tenant = ? AND node = ? AND state = 'timed_out' AND
             requested_at = (SELECT MAX(requested_at) FROM token_rotations WHERE tenant = ? AND node = ?)",
        )
        .bind(&tenant)
        .bind(&name)
        .bind(&tenant)
        .bind(&name)
        .fetch_optional(&mut *tx)
        .await?
        .is_some();
        if stale {
            sqlx::query("UPDATE nodes SET pending_token_hash = NULL WHERE tenant = ? AND name = ?")
                .bind(&tenant)
                .bind(&name)
                .execute(&mut *tx)
                .await?;
            end_rotations(&mut tx, &tenant, &name, "failed", Some("the node linked with its old token")).await?;
        }
    } else {
        promote(&mut tx, &tenant, &name, &h).await?;
    }
    tx.commit().await?;
    Ok(Some((tenant, name)))
}

/// The node uses its new token: it becomes its token, and the rotation is done.
async fn promote(tx: &mut sqlx::SqliteConnection, tenant: &str, node: &str, new_hash: &str) -> anyhow::Result<bool> {
    let n = sqlx::query(
        "UPDATE nodes SET token_hash = pending_token_hash, pending_token_hash = NULL
         WHERE tenant = ? AND name = ? AND pending_token_hash = ?",
    )
    .bind(tenant)
    .bind(node)
    .bind(new_hash)
    .execute(&mut *tx)
    .await?;
    if n.rows_affected() == 1 {
        end_rotations(tx, tenant, node, "done", None).await?;
    }
    Ok(n.rows_affected() == 1)
}

/// Send the rotations waiting for linked nodes, and time out the ones nobody confirmed.
pub async fn run(app: Arc<App>) {
    loop {
        if let Err(e) = tick(&app).await {
            tracing::warn!("rotating node tokens: {e}");
        }
        tokio::time::sleep(EVERY).await;
    }
}

pub async fn tick(app: &App) -> anyhow::Result<()> {
    let now = now_ms();
    let rows =
        sqlx::query("SELECT tenant, node, requested_at, state FROM token_rotations WHERE state IN ('pending', 'sent')")
            .fetch_all(&app.db)
            .await?;
    for r in rows {
        let (tenant, node, at, state): (String, String, i64, String) = (r.get(0), r.get(1), r.get(2), r.get(3));
        if now - at > ROTATE_TIMEOUT_MS {
            let problem = if state == "pending" {
                "the node wasn't linked: nothing was sent, and its token is unchanged"
            } else {
                "the node didn't confirm: whichever token it links with next stays its token"
            };
            finish(&app.db, &tenant, &node, at, "timed_out", Some(problem)).await?;
            continue;
        }
        if state != "pending" {
            continue;
        }
        let Some((peer, conn)) = app.links.peer_conn(&tenant, &node).await else { continue };
        send(app, &peer, conn, &tenant, &node, at).await?;
    }
    Ok(())
}

async fn finish(db: &Db, tenant: &str, node: &str, at: i64, state: &str, problem: Option<&str>) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE token_rotations SET state = ?, finished_at = ?, problem = ? WHERE tenant = ? AND node = ? AND requested_at = ?",
    )
    .bind(state)
    .bind(now_ms())
    .bind(problem)
    .bind(tenant)
    .bind(node)
    .bind(at)
    .execute(db)
    .await?;
    Ok(())
}

/// Send one rotation: the new token's hash is kept as the node's second token before it leaves, so a node that wrote
/// it can link with it whatever happens to the answer.
/// `conn` is the link `peer` belongs to, which counts as the new token from then on.
async fn send(
    app: &App,
    peer: &fleetlayer_plugin::Peer,
    conn: u64,
    tenant: &str,
    node: &str,
    at: i64,
) -> anyhow::Result<()> {
    let token = format!("fln_{}", new_secret());
    let new_hash = hash(&token);
    {
        // Immediate: a `rotate-token` committing between the check that it's still waiting and the write below waits
        // for this one, rather than failing it (and the rest of the tick) with a stale snapshot.
        let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
        // A suspended machine's node (its machine paused) gets no new token: it's linked only until the suspension
        // closes its link, and a token sent now would let it link again.
        let suspended: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM provisioned_nodes WHERE tenant = ? AND node = ? AND suspended_at IS NOT NULL)",
        )
        .bind(tenant)
        .bind(node)
        .fetch_one(&mut *tx)
        .await?;
        if suspended {
            end_rotations(&mut tx, tenant, node, "failed", Some("the node is suspended (its machine is paused)"))
                .await?;
            tx.commit().await?;
            return Ok(());
        }
        // Still waiting: a `rotate-token`, a removal or a person's removal since `tick` read it ended it, and a token
        // sent now would undo that.
        let still_pending: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM token_rotations WHERE tenant = ? AND node = ? AND requested_at = ? AND state = 'pending')",
        )
        .bind(tenant)
        .bind(node)
        .bind(at)
        .fetch_one(&mut *tx)
        .await?;
        if !still_pending {
            return Ok(());
        }
        freeze_enrolment(&mut tx, tenant, node).await?;
        sqlx::query("UPDATE nodes SET pending_token_hash = ? WHERE tenant = ? AND name = ?")
            .bind(&new_hash)
            .bind(tenant)
            .bind(node)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE token_rotations SET state = 'sent' WHERE tenant = ? AND node = ? AND requested_at = ?")
            .bind(tenant)
            .bind(node)
            .bind(at)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
    }
    // The link it goes over counts as the new token before the node can confirm it, so the token check at a ping never
    // sees the old one withdrawn and the new one not yet counted.
    app.links.rotation_sent(conn, &new_hash);
    let msg = l::TokenRotate { token };
    let answer: Result<serde_json::Value, _> =
        peer.request_within(l::method::TOKEN_ROTATE, &msg, Duration::from_secs(20)).await;
    match answer {
        Ok(_) => {
            let mut tx = app.db.begin().await?;
            let done = promote(&mut tx, tenant, node, &new_hash).await?;
            tx.commit().await?;
            if done {
                announce(app, tenant, "node.token_rotated", node, format!("{node}'s token was rotated")).await;
            }
        }
        // The node said it couldn't write it: it keeps its old token, and the new one goes.
        Err(e) if e.code == fleetlayer_protocol::rpc::code::REFUSED => {
            sqlx::query(
                "UPDATE nodes SET pending_token_hash = NULL WHERE tenant = ? AND name = ? AND pending_token_hash = ?",
            )
            .bind(tenant)
            .bind(node)
            .bind(&new_hash)
            .execute(&app.db)
            .await?;
            let why = format!("the node couldn't keep the new token: {}", e.message);
            finish(&app.db, tenant, node, at, "failed", Some(&why)).await?;
        }
        // No answer (the link dropped, or it took too long): it may have written it, so both work until it links again.
        Err(_) => {}
    }
    Ok(())
}

/// Publish a node token event on `access` and write it to the audit log.
pub async fn announce(app: &App, tenant: &str, kind: &str, node: &str, summary: String) {
    let entry = crate::audit::Entry {
        decision: "approved".into(),
        subject: format!("-@{node}"),
        verb: kind.into(),
        target: format!("node:{node}"),
        reason: summary.clone(),
    };
    if let Err(e) = app.audit.record(&app.db, tenant, entry).await {
        tracing::error!(node, "a node token's audit entry couldn't be written: {e}");
    }
    let e = fleetlayer_protocol::ext::Event {
        channel: "access".into(),
        kind: kind.into(),
        subject: Some(format!("-@{node}")),
        at: jiff::Timestamp::now(),
        dedupe_key: None,
        summary,
        body: json!({"node": node}),
    };
    let _ = crate::route::publish(app, tenant, e, "fleetlayer access control").await;
}

/// Store a node token event on `access` from the operator's command line (no audit chain or delivery there: it shows
/// in `GET /v1/events` and to readers of the channel).
pub async fn record(db: &Db, tenant: &str, kind: &str, node: &str, summary: String) {
    let e = fleetlayer_protocol::ext::Event {
        channel: "access".into(),
        kind: kind.into(),
        subject: Some(format!("-@{node}")),
        at: jiff::Timestamp::now(),
        dedupe_key: None,
        summary,
        body: json!({"node": node}),
    };
    if let Err(e) = db::add_event(db, tenant, &e, "fleetlayer access control").await {
        tracing::warn!(node, "recording a node token event: {e}");
    }
}

/// `POST /v1/nodes/join` (only POST; the join token as the bearer, the node's public key in the body): trade a join
/// token for the node's own, once. Every refusal is the same 401, limited per address, and nothing names the token.
pub async fn post_join(
    axum::extract::State(app): axum::extract::State<Arc<App>>,
    parts: axum::http::request::Parts,
    body: Option<axum::Json<l::JoinRequest>>,
) -> axum::response::Response {
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    let refused = || (StatusCode::UNAUTHORIZED, REFUSED).into_response();
    let headers = &parts.headers;
    let source = source(&parts);
    if !may_try(&source) {
        return (StatusCode::TOO_MANY_REQUESTS, "too many join attempts: try again in a minute").into_response();
    }
    let token = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or_default();
    let Some(axum::Json(body)) = body else { return refused() };
    match redeem_proven(&app.db, token.trim(), &body.public_key, body.proof.as_deref(), &source).await {
        Ok(Redeemed::Challenge(c)) => {
            (StatusCode::CONFLICT, axum::Json(l::JoinChallenge { challenge: c })).into_response()
        }
        Ok(Redeemed::Joined(j)) => {
            // Its old links close first, rather than at their next ping: the join dropped its sign key's pin, and a
            // link of the old token mustn't pin one meanwhile (sc-10329).
            app.links.kick(&j.tenant, &j.node);
            let summary = format!(
                "{} joined with a join token made by {}, from {source}: its old token stopped working, its key is \
                 pinned, and its next link pins its sign key",
                j.node, j.made_by
            );
            announce(&app, &j.tenant, "node.joined", &j.node, summary).await;
            tracing::info!(node = %j.node, %source, "a node joined with a join token");
            axum::Json(l::JoinAnswer { node: j.node, token: j.token }).into_response()
        }
        Ok(Redeemed::Refused) => {
            tracing::info!(%source, "a join token was refused");
            refused()
        }
        Err(e) => {
            tracing::error!("redeeming a join token: {e}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

static TRUSTED_PROXIES: std::sync::OnceLock<Vec<(std::net::IpAddr, u8)>> = std::sync::OnceLock::new();

/// `trusted_proxies` in control.yaml: the proxies (addresses or CIDR ranges) whose X-Forwarded-For is believed.
pub fn trust_proxies(list: Vec<(std::net::IpAddr, u8)>) {
    let _ = TRUSTED_PROXIES.set(list);
}

pub(crate) fn in_range(ip: std::net::IpAddr, (net, bits): (std::net::IpAddr, u8)) -> bool {
    match (ip, net) {
        (std::net::IpAddr::V4(a), std::net::IpAddr::V4(n)) => {
            let mask = if bits == 0 { 0 } else { u32::MAX << (32 - u32::from(bits.min(32))) };
            u32::from(a) & mask == u32::from(n) & mask
        }
        (std::net::IpAddr::V6(a), std::net::IpAddr::V6(n)) => {
            let mask = if bits == 0 { 0 } else { u128::MAX << (128 - u32::from(bits.min(128))) };
            u128::from(a) & mask == u128::from(n) & mask
        }
        _ => false,
    }
}

/// A `trusted_proxies` entry: an address, or an address and prefix length (`10.42.0.0/16`).
pub fn parse_range(s: &str) -> anyhow::Result<(std::net::IpAddr, u8)> {
    let (ip, bits) = match s.split_once('/') {
        Some((ip, bits)) => (ip.parse::<std::net::IpAddr>()?, bits.parse::<u8>()?),
        None => {
            let ip: std::net::IpAddr = s.parse()?;
            (ip, if ip.is_ipv4() { 32 } else { 128 })
        }
    };
    anyhow::ensure!(bits <= if ip.is_ipv4() { 32 } else { 128 }, "{s}: the prefix is too long");
    Ok((ip, bits))
}

/// Where a request comes from: the connection's own address, or, when that address is a trusted proxy
/// (`trusted_proxies`), the last address it appended to X-Forwarded-For. Without the connection's address (a listener
/// that doesn't record it), `direct`: the header alone is never believed.
pub(crate) fn source(parts: &axum::http::request::Parts) -> String {
    let forwarded = || {
        parts
            .headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.rsplit(',').next())
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 64)
            .map(str::to_string)
    };
    let peer = parts.extensions.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0.ip());
    match peer {
        Some(ip) if TRUSTED_PROXIES.get().is_some_and(|t| t.iter().any(|r| in_range(ip, *r))) => {
            forwarded().unwrap_or_else(|| ip.to_string())
        }
        Some(ip) => ip.to_string(),
        None => "direct".to_string(),
    }
}

/// A time in words for the operator.
pub fn when(ms: i64) -> String {
    jiff::Timestamp::from_millisecond(ms).map(|t| t.strftime("%Y-%m-%d %H:%M:%S UTC").to_string()).unwrap_or_default()
}

/// Join attempts by time, per source address and overall: a limit per minute.
static ATTEMPTS: LazyLock<Mutex<HashMap<String, Vec<i64>>>> = LazyLock::new(Default::default);

/// Whether one more join attempt from `source` fits the limits.
pub fn may_try(source: &str) -> bool {
    let now = now_ms();
    let mut a = ATTEMPTS.lock().unwrap_or_else(|e| e.into_inner());
    a.retain(|_, v| {
        v.retain(|t| now - t < 60_000);
        !v.is_empty()
    });
    let overall: usize = a.values().map(Vec::len).sum();
    let mine = a.get(source).map_or(0, Vec::len);
    if mine >= JOINS_PER_SOURCE || overall >= JOINS_PER_MINUTE {
        return false;
    }
    a.entry(source.to_string()).or_default().push(now);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::NodeConn;
    use async_trait::async_trait;
    use fleetlayer_plugin::{Handler, Peer};
    use fleetlayer_protocol::rpc::RpcError;
    use serde_json::Value;
    use tokio::sync::mpsc;

    const KEY: &str = "age1qyqszqgpqyqszqgpqyqszqgpqyqszqgpqyqszqgpqyqszqgpqyqsx6jc8m";

    async fn app() -> Arc<App> {
        Arc::new(App {
            db: db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: Default::default(),
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        })
    }

    /// A linked node that keeps (or refuses, or never answers) a rotated token.
    struct FakeNode {
        kept: tokio::sync::Mutex<Vec<String>>,
        answer: &'static str,
    }

    #[async_trait]
    impl Handler for FakeNode {
        async fn request(&self, _peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
            assert_eq!(method, l::method::TOKEN_ROTATE);
            match self.answer {
                "refuse" => Err(RpcError::refused("the disk is full")),
                "silent" => {
                    self.kept.lock().await.push(p["token"].as_str().unwrap().to_string());
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    Ok(json!({}))
                }
                _ => {
                    self.kept.lock().await.push(p["token"].as_str().unwrap().to_string());
                    Ok(json!({}))
                }
            }
        }
    }

    struct Nothing;
    #[async_trait]
    impl Handler for Nothing {
        async fn request(&self, _peer: &Peer, method: &str, _p: Value) -> Result<Value, RpcError> {
            Err(RpcError::method_not_found(method))
        }
    }

    async fn link(app: &App, node: &str, answer: &'static str) -> Arc<FakeNode> {
        let (a_tx, a_rx) = mpsc::channel(16);
        let (b_tx, b_rx) = mpsc::channel(16);
        let fake = Arc::new(FakeNode { kept: Default::default(), answer });
        let (control_side, _) = fleetlayer_plugin::connect_frames(a_rx, b_tx, Arc::new(Nothing));
        let (_node_side, _) = fleetlayer_plugin::connect_frames(b_rx, a_tx, fake.clone());
        app.links.nodes.lock().await.insert(("default".into(), node.into()), NodeConn { peer: control_side, conn: 0 });
        fake
    }

    async fn key_of(db: &Db, node: &str) -> Option<String> {
        sqlx::query("SELECT public_key FROM nodes WHERE name = ?").bind(node).fetch_one(db).await.unwrap().get(0)
    }

    /// `join_at_start` adds a node that isn't there with the join token whose hash the file holds, once: a restart
    /// leaves the node, joined or not, alone.
    #[tokio::test]
    async fn join_at_start_adds_a_missing_node_once() {
        let app = app().await;
        let db = &app.db;
        let dir = tempfile::tempdir().unwrap();
        let join = format!("{JOIN_PREFIX}{}", new_secret());
        let file = dir.path().join("signer-join");
        std::fs::write(&file, format!("{}\n", hash(&join))).unwrap();
        let nodes = vec![("signer".to_string(), file.clone())];
        assert_eq!(join_at_start(&app, "default", &nodes).await.unwrap(), vec!["signer".to_string()]);
        // Not joined within the day (the signer was stopped): a restart renews the unused token.
        sqlx::query("UPDATE join_tokens SET expires_at = 1").execute(db).await.unwrap();
        assert!(join_at_start(&app, "default", &nodes).await.unwrap().is_empty());
        let j = redeem(db, &join, KEY, "10.0.0.9").await.unwrap().expect("joined with the renewed token");
        assert_eq!((j.node.as_str(), j.made_by.as_str()), ("signer", "control.yaml"));
        // Again (a restart): nothing added, and the node keeps the token it got.
        std::fs::write(&file, hash(&format!("{JOIN_PREFIX}{}", new_secret()))).unwrap();
        assert!(join_at_start(&app, "default", &nodes).await.unwrap().is_empty());
        assert_eq!(node_for_token(db, &j.token).await.unwrap(), Some(("default".into(), "signer".into())));
        // Removed, then a restart with the same token: it isn't added again for whoever else read that token.
        std::fs::write(&file, hash(&join)).unwrap();
        assert!(db::remove_node(db, "default", "signer").await.unwrap());
        assert!(join_at_start(&app, "default", &nodes).await.unwrap().is_empty());
        assert!(redeem(db, &join, KEY, "10.0.0.9").await.unwrap().is_none());
        // A missing file adds nothing and doesn't stop the control plane; one that holds no hash is refused.
        let missing = vec![("dashboard".to_string(), dir.path().join("absent"))];
        assert!(join_at_start(&app, "default", &missing).await.unwrap().is_empty());
        std::fs::write(&file, "not a hash").unwrap();
        let other = vec![("dashboard".to_string(), file)];
        assert!(join_at_start(&app, "default", &other).await.unwrap_err().to_string().contains("64 hex digits"));
    }

    #[tokio::test]
    async fn a_join_token_works_once_replaces_the_token_and_pins_the_key() {
        let app = app().await;
        let db = &app.db;
        let old = db::enrol(db, "default", "build").await.unwrap();
        let before = enrolment(db, "default", "build").await.unwrap().unwrap();
        assert!(join_token(db, "default", "nope", JOIN_MIN_MS, "op").await.is_err(), "no such node");
        assert!(join_token(db, "default", "build", JOIN_MAX_MS + 1, "op").await.is_err(), "a day at most");
        let first = join_token(db, "default", "build", JOIN_MIN_MS, "op").await.unwrap();
        let join = join_token(db, "default", "build", JOIN_MIN_MS, "op").await.unwrap();
        assert!(join.starts_with(JOIN_PREFIX));
        assert!(redeem(db, &first, KEY, "1.2.3.4").await.unwrap().is_none(), "a newer join token replaces it");
        assert!(redeem(db, &join, "not-a-key", "1.2.3.4").await.unwrap().is_none(), "a key that isn't one");
        let j = redeem(db, &join, KEY, "1.2.3.4").await.unwrap().expect("joined");
        assert_eq!((j.tenant.as_str(), j.node.as_str(), j.made_by.as_str()), ("default", "build", "op"));
        assert!(j.token.starts_with("fln_"));
        assert_eq!(node_for_token(db, &j.token).await.unwrap(), Some(("default".into(), "build".into())));
        assert!(node_for_token(db, &old).await.unwrap().is_none(), "the old token stopped working");
        assert_eq!(key_of(db, "build").await.as_deref(), Some(KEY), "its key is pinned in the same call");
        assert_ne!(enrolment(db, "default", "build").await.unwrap().unwrap(), before, "a join is a new enrolment");
        assert!(redeem(db, &join, KEY, "1.2.3.4").await.unwrap().is_none(), "once only");
        // A machine that comes back with a new sign key (sc-10329): refused until a join token, which re-pins it.
        use fleetlayer_secrets::workload::NodeKey;
        let (a, b) = (NodeKey::from_seed([1; 32]).public(), NodeKey::from_seed([2; 32]).public());
        assert_eq!(db::check_sign_key(db, "default", "build", &a).await.unwrap(), Ok(()));
        let e = db::check_sign_key(db, "default", "build", &b).await.unwrap().unwrap_err();
        assert!(e.contains("join token"), "the refusal names the way back: {e}");
        let again = join_token(db, "default", "build", JOIN_MIN_MS, "op").await.unwrap();
        let joined = redeem(db, &again, KEY, "1.2.3.4").await.unwrap().expect("joined, with the same node key");
        // A link of the token the join replaced can't pin a key, even past its hello's check (the pin checks the
        // token in the same statement).
        let stale = [db::hash(&j.token)];
        assert!(db::check_sign_key_for(db, "default", "build", &a, Some(&stale)).await.unwrap().is_err());
        assert_eq!(db::node_sign_key(db, "default", "build").await.unwrap(), None, "nothing pinned");
        assert!(db::check_sign_key_for(db, "default", "build", &a, Some(&[])).await.unwrap().is_err(), "no token");
        assert_eq!(db::node_sign_key(db, "default", "build").await.unwrap(), None, "still nothing pinned");
        let fresh = [db::hash(&joined.token)];
        assert_eq!(
            db::check_sign_key_for(db, "default", "build", &b, Some(&fresh)).await.unwrap(),
            Ok(()),
            "its new sign key, on a link of its new token"
        );
        // Expired, and a removed node: refused alike.
        let late = join_token(db, "default", "build", JOIN_MIN_MS, "op").await.unwrap();
        sqlx::query("UPDATE join_tokens SET expires_at = 1").execute(db).await.unwrap();
        assert!(redeem(db, &late, KEY, "x").await.unwrap().is_none());
        let gone = join_token(db, "default", "build", JOIN_MIN_MS, "op").await.unwrap();
        db::remove_node(db, "default", "build").await.unwrap();
        assert!(redeem(db, &gone, KEY, "x").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn the_join_route_refuses_alike_and_limits_each_address() {
        let app = app().await;
        db::enrol(&app.db, "default", "box").await.unwrap();
        let join = join_token(&app.db, "default", "box", JOIN_MIN_MS, "op").await.unwrap();
        let call = |token: &str, from: &str| {
            let mut h = axum::http::HeaderMap::new();
            h.insert("authorization", format!("Bearer {token}").parse().unwrap());
            // Each caller is its own connection; a header naming another address isn't believed without a proxy.
            h.insert("x-forwarded-for", "203.0.113.200".parse().unwrap());
            let peer: std::net::SocketAddr = format!("{from}:40000").parse().unwrap();
            let app = app.clone();
            async move {
                let mut req = axum::http::Request::new(());
                *req.headers_mut() = h;
                req.extensions_mut().insert(axum::extract::ConnectInfo(peer));
                let r = post_join(
                    axum::extract::State(app),
                    req.into_parts().0,
                    Some(axum::Json(l::JoinRequest { public_key: KEY.into(), proof: None })),
                )
                .await;
                let status = r.status();
                let b = axum::body::to_bytes(r.into_body(), 1 << 16).await.unwrap();
                (status, String::from_utf8(b.to_vec()).unwrap())
            }
        };
        let (s, body) = call("flj_wrong", "9.9.9.1").await;
        assert_eq!((s.as_u16(), body.as_str()), (401, REFUSED));
        let (s, body) = call(&join, "9.9.9.1").await;
        assert_eq!(s.as_u16(), 200, "{body}");
        let a: l::JoinAnswer = serde_json::from_str(&body).unwrap();
        assert_eq!(a.node, "box");
        let (s, body) = call(&join, "9.9.9.1").await;
        assert_eq!((s.as_u16(), body.as_str()), (401, REFUSED), "used: the same answer");
        assert!(!format!("{a:?}").contains(&a.token), "never printed in a debug line");
        // Ten a minute from one address.
        for _ in 0..7 {
            call("flj_x", "9.9.9.2").await;
        }
        let mut last = 0;
        for _ in 0..8 {
            last = call("flj_x", "9.9.9.1").await.0.as_u16();
        }
        assert_eq!(last, 429);
        assert_eq!(call("flj_x", "9.9.9.3").await.0.as_u16(), 401, "another address has its own");
        // The join is on the access channel, without the token.
        let events = db::recent_events_with_bodies(&app.db, "default", 10).await.unwrap();
        let joined = events.iter().find(|e| e["kind"] == "node.joined").expect("announced");
        assert!(!joined.to_string().contains(&a.token) && !joined.to_string().contains(&join), "{joined}");
    }

    #[tokio::test]
    async fn a_rotation_reaches_a_linked_node_and_keeps_the_enrolment() {
        let app = app().await;
        let db = &app.db;
        let old = db::enrol(db, "default", "w").await.unwrap();
        let before = enrolment(db, "default", "w").await.unwrap().unwrap();
        // Not linked: it waits, and the old token still works.
        let at = request_rotation(db, "default", "w", "op").await.unwrap();
        tick(&app).await.unwrap();
        assert_eq!(latest(db, "default", "w").await.unwrap().unwrap().state, "pending");
        assert!(node_for_token(db, &old).await.unwrap().is_some());
        // Linked: sent, kept, and the old one stops.
        let fake = link(&app, "w", "keep").await;
        app.links.set_link_token(0, hash(&old));
        tick(&app).await.unwrap();
        let r = latest(db, "default", "w").await.unwrap().unwrap();
        assert_eq!((r.requested_at, r.state.as_str()), (at, "done"));
        let new = fake.kept.lock().await[0].clone();
        assert!(node_for_token(db, &old).await.unwrap().is_none(), "the old token stopped");
        assert!(node_for_token(db, &new).await.unwrap().is_some());
        // The link it answered over counts as the new token now, so the check of an open link's token keeps it open.
        let counts_as = app.links.link_tokens_of(0);
        assert_eq!(counts_as, [hash(&old), hash(&new)]);
        assert!(crate::link::token_still_valid(db, "default", "w", &counts_as[1]).await.unwrap());
        assert_eq!(enrolment(db, "default", "w").await.unwrap().unwrap(), before, "a rotation keeps the enrolment");
        let events = db::recent_events_with_bodies(db, "default", 10).await.unwrap();
        assert!(events.iter().any(|e| e["kind"] == "node.token_rotated" && !e.to_string().contains(&new)));
    }

    /// A rotation `tick` read as waiting that a `rotate-token --print` ended before it went out isn't sent: the token
    /// sent would undo the replacement.
    #[tokio::test]
    async fn a_rotation_ended_before_it_goes_out_isnt_sent() {
        let app = app().await;
        let db = &app.db;
        db::enrol(db, "default", "w").await.unwrap();
        let fake = link(&app, "w", "keep").await;
        let at = request_rotation(db, "default", "w", "op").await.unwrap();
        let printed = rotate_now(db, "default", "w").await.unwrap();
        let (peer, conn) = app.links.peer_conn("default", "w").await.unwrap();
        send(&app, &peer, conn, "default", "w", at).await.unwrap();
        assert!(fake.kept.lock().await.is_empty(), "nothing sent");
        assert!(node_for_token(db, &printed).await.unwrap().is_some(), "the printed token still works");
        let pending: Option<String> =
            sqlx::query_scalar("SELECT pending_token_hash FROM nodes WHERE name = 'w'").fetch_one(db).await.unwrap();
        assert!(pending.is_none());
    }

    #[tokio::test]
    async fn a_node_that_cant_keep_it_keeps_its_old_token_and_one_that_doesnt_answer_may_use_either() {
        let app = app().await;
        let db = &app.db;
        let old = db::enrol(db, "default", "r").await.unwrap();
        link(&app, "r", "refuse").await;
        request_rotation(db, "default", "r", "op").await.unwrap();
        tick(&app).await.unwrap();
        let r = latest(db, "default", "r").await.unwrap().unwrap();
        assert_eq!(r.state, "failed");
        assert!(r.problem.unwrap().contains("the disk is full"));
        assert!(node_for_token(db, &old).await.unwrap().is_some());

        // No answer: both work until it links; the new one, once used, is its token.
        let old = db::enrol(db, "default", "s").await.unwrap();
        let fake = link(&app, "s", "silent").await;
        let at = request_rotation(db, "default", "s", "op").await.unwrap();
        let app2 = app.clone();
        let sending = tokio::spawn(async move { tick(&app2).await });
        for _ in 0..100 {
            if !fake.kept.lock().await.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let new = fake.kept.lock().await[0].clone();
        assert_eq!(latest(db, "default", "s").await.unwrap().unwrap().state, "sent");
        assert!(request_rotation(db, "default", "s", "op").await.is_err(), "one waits already");
        sending.abort();
        assert!(node_for_token(db, &new).await.unwrap().is_some(), "it links with the new one");
        assert!(node_for_token(db, &old).await.unwrap().is_none(), "and the old one stops");
        let r = latest(db, "default", "s").await.unwrap().unwrap();
        assert_eq!((r.requested_at, r.state.as_str()), (at, "done"));

        // Timed out, and the node comes back with its old token: the new one goes.
        let old = db::enrol(db, "default", "t").await.unwrap();
        request_rotation(db, "default", "t", "op").await.unwrap();
        sqlx::query("UPDATE token_rotations SET state = 'sent' WHERE node = 't'").execute(db).await.unwrap();
        sqlx::query("UPDATE nodes SET pending_token_hash = ? WHERE name = 't'")
            .bind(hash("fln_unused"))
            .execute(db)
            .await
            .unwrap();
        sqlx::query("UPDATE token_rotations SET requested_at = 1 WHERE node = 't'").execute(db).await.unwrap();
        tick(&app).await.unwrap();
        let r = latest(db, "default", "t").await.unwrap().unwrap();
        assert_eq!(r.state, "timed_out");
        assert!(r.problem.unwrap().contains("didn't confirm"));
        assert!(node_for_token(db, &old).await.unwrap().is_some());
        assert!(node_for_token(db, "fln_unused").await.unwrap().is_none(), "given up once it used the old one");
        assert_eq!(latest(db, "default", "t").await.unwrap().unwrap().state, "failed");

        // --print: the old one stops at once, the enrolment stays.
        let before = enrolment(db, "default", "t").await.unwrap().unwrap();
        let printed = rotate_now(db, "default", "t").await.unwrap();
        assert!(node_for_token(db, &old).await.unwrap().is_none());
        assert!(node_for_token(db, &printed).await.unwrap().is_some());
        assert_eq!(enrolment(db, "default", "t").await.unwrap().unwrap(), before);
    }
}
