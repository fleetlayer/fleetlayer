//! Outside agents (sc-12800): a person's agent that runs on no machine of the plane, such as an assistant in another
//! company's app, addressed `<name>@<label>` (`kiwi@muse`). The label is the admin's choice and means nothing in itself;
//! it shares one namespace with the plane's machine names, kept by the database (`name_claims`, migration 0147).
//!
//! Its key is `flk_out_<id>_<secret><checksum>`: a public ID to find it by, 256 random bits, and a CRC32 that lets a
//! secret scanner tell a real key from text that looks like one. Only the key's SHA-256 is kept, compared in constant
//! time. The key is kept in this table alone, so no other route (the API, a node's link, the hooks) can find it, and
//! each of them refuses a `flk_out_` key up front ([`is_key`]).

use sqlx::Row;
use unicode_normalization::UnicodeNormalization;

use crate::db::{Db, now_ms};

/// What every outside agent's key starts with.
pub const KEY_PREFIX: &str = "flk_out_";
/// The base62 alphabet of a key's secret and checksum.
const BASE62: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
/// A secret's length in base62: 43 characters hold 256 bits.
const SECRET_LEN: usize = 43;
/// A checksum's length in base62: 6 characters hold 32 bits.
const CHECK_LEN: usize = 6;
/// The longest title shown on an outside agent's messages.
pub const MAX_TITLE: usize = 80;

/// An outside agent, without its key.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct OutsideAgent {
    pub id: String,
    pub tenant: String,
    pub name: String,
    pub label: String,
    /// `person:<handle>`, the person it acts for.
    pub owner: String,
    /// What its messages say it is ("Kiwi, Masha's Muse agent"). Only this record sets it.
    pub title: String,
    pub created_at: i64,
    pub created_by: String,
    pub rotated_at: Option<i64>,
}

impl OutsideAgent {
    /// `<name>@<label>`, as rules name it.
    pub fn address(&self) -> String {
        format!("{}@{}", self.name, self.label)
    }
}

/// Whether `token` is an outside agent's key: every route other than an outside agent's own refuses one.
pub fn is_key(token: &str) -> bool {
    token.trim().starts_with(KEY_PREFIX)
}

/// `len` base62 characters, unbiased: bytes from the system's randomness, those of 248 and over dropped.
pub(crate) fn random_base62(len: usize) -> String {
    let mut out = String::with_capacity(len);
    while out.len() < len {
        let bytes: [u8; 64] = rand::random();
        for b in bytes.into_iter().filter(|b| *b < 248) {
            if out.len() < len {
                out.push(BASE62[(b % 62) as usize] as char);
            }
        }
    }
    out
}

/// The checksum of everything before it, as six base62 characters.
fn checksum(body: &str) -> String {
    let mut c = crc32fast::hash(body.as_bytes()) as u64;
    let mut digits = [0u8; CHECK_LEN];
    for d in digits.iter_mut().rev() {
        *d = BASE62[(c % 62) as usize];
        c /= 62;
    }
    String::from_utf8_lossy(&digits).into_owned()
}

/// A new key for agent `id`.
fn mint(id: &str) -> String {
    let body = format!("{KEY_PREFIX}{id}_{}", random_base62(SECRET_LEN));
    let check = checksum(&body);
    format!("{body}{check}")
}

/// The agent ID in `key`, when it's shaped like a key and its checksum holds. Nothing is looked up before this.
pub(crate) fn key_id(key: &str) -> Option<&str> {
    let rest = key.strip_prefix(KEY_PREFIX)?;
    let (id, tail) = rest.split_once('_')?;
    let ok_id = id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase());
    if !ok_id || tail.len() != SECRET_LEN + CHECK_LEN || !tail.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    let (body, check) = key.split_at(key.len() - CHECK_LEN);
    (checksum(body) == check).then_some(id)
}

/// A label as it's kept and compared: NFKC, then lower-case, the characters and length of a machine's name.
pub fn label_of(raw: &str) -> Result<String, String> {
    let l: String = raw.trim().nfkc().collect::<String>().to_lowercase();
    if crate::db::valid_name(&l) {
        Ok(l)
    } else {
        Err(format!("{raw:?} can't be a label: up to 64 letters, digits, '-' and '_', like a machine's name"))
    }
}

/// A name as it's kept (its own spelling) and as it's compared (NFKC, lower-case).
fn name_of(raw: &str) -> Result<(String, String), String> {
    let n: String = raw.trim().nfkc().collect();
    if let Some(p) = fleetlayer_protocol::ext::rename_problem(&n) {
        return Err(p.replace("a session's name", "an outside agent's name"));
    }
    if n.contains(['*', '?']) {
        return Err(format!("{raw:?} can't be an outside agent's name: no '*' or '?'"));
    }
    Ok((n.clone(), n.to_lowercase()))
}

/// `<name>@<label>` split, or why not.
pub fn parse_address(address: &str) -> Result<(String, String, String), String> {
    let (name, label) = address
        .rsplit_once('@')
        .ok_or_else(|| format!("{address:?} isn't an outside agent's address: <name>@<label>, such as kiwi@muse"))?;
    let (name, name_norm) = name_of(name)?;
    Ok((name, name_norm, label_of(label)?))
}

/// The text of every stored row that may name `<something>@<node>`: the applied policy, subscriptions, watches,
/// shares, approvals and the rest. A label one of them names as a machine would start covering the new agent.
const NAMING: [(&str, &str); 14] = [
    ("policy_files", "text"),
    ("member_agents", "pattern"),
    ("subscriptions", "target"),
    ("subscription_lapses", "target"),
    ("subject_fallbacks", "target"),
    ("watches", "target"),
    ("message_log", "from_subject"),
    ("message_log", "to_subject"),
    ("shares", "target"),
    ("session_parents", "parent"),
    ("approvals", "subject"),
    ("approvals", "target"),
    ("api_tokens", "owner"),
    ("peer_pairs", "local"),
];

/// Where `text` names `label` after an `@`: `x@label` followed by the end or a character a machine name can't have.
fn names_label(text: &str, label: &str) -> bool {
    let lower = text.to_lowercase();
    let needle = format!("@{label}");
    lower.match_indices(&needle).any(|(at, _)| {
        lower[at + needle.len()..].chars().next().is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
    })
}

async fn named_in_rows(tx: &mut sqlx::SqliteConnection, tenant: &str, label: &str) -> anyhow::Result<Vec<String>> {
    let mut found = vec![];
    let like = format!("%@{label}%");
    for (table, col) in NAMING {
        // Table and column names come from `NAMING`, never from input.
        let rows: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT {col} FROM {table} WHERE tenant = ? AND {col} IS NOT NULL AND lower({col}) LIKE ?"
        )))
        .bind(tenant)
        .bind(&like)
        .fetch_all(&mut *tx)
        .await?;
        // Every row that might name it, never a first few: `@mu` hides among `@music…` (hosted audit, #584).
        if rows.iter().any(|t| names_label(t, label)) {
            found.push(if table == "policy_files" {
                "the access policy".to_string()
            } else {
                format!("{table}.{col}")
            });
        }
    }
    Ok(found)
}

/// Words for a refusal the database gave on `name_claims`, or None for another error.
pub fn claim_refusal(e: &anyhow::Error, name: &str) -> Option<String> {
    let text = format!("{e:#}");
    let why = text.split("name_claims: ").nth(1)?;
    let why = why.split(['\n', '"']).next().unwrap_or(why).trim();
    Some(format!("{name} is already {why}: the part after the '@' names one thing only"))
}

fn from_row(r: &sqlx::sqlite::SqliteRow) -> OutsideAgent {
    OutsideAgent {
        id: r.get("id"),
        tenant: r.get("tenant"),
        name: r.get("name"),
        label: r.get("label"),
        owner: r.get("owner"),
        title: r.get("title"),
        created_at: r.get("created_at"),
        created_by: r.get("created_by"),
        rotated_at: r.get("rotated_at"),
    }
}

const COLUMNS: &str = "id, tenant, name, label, owner, title, created_at, created_by, rotated_at";

/// Add outside agent `address` (`<name>@<label>`) for `owner` (`person:<handle>`, a member of the tenant): returns it
/// and its key, shown once. Refused when the label is any other kind of name (a machine's now or before, a connected
/// fleet's), or when stored rows already name it as a machine.
pub async fn add(
    db: &Db,
    tenant: &str,
    address: &str,
    owner: &str,
    title: Option<&str>,
    by: &str,
) -> anyhow::Result<(OutsideAgent, String)> {
    let (name, name_norm, label) = parse_address(address).map_err(anyhow::Error::msg)?;
    let handle = owner
        .strip_prefix("person:")
        .ok_or_else(|| anyhow::anyhow!("an outside agent's owner is a person: person:<handle> (got {owner:?})"))?;
    let mut conn = db.acquire().await?;
    // One write transaction from the first read: the checks and the insert can't be split by another writer.
    sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await?;
    let result = async {
        let person: Option<String> =
            sqlx::query_scalar("SELECT person FROM members WHERE tenant = ? AND handle = ? AND removed_at IS NULL")
                .bind(tenant)
                .bind(handle)
                .fetch_optional(&mut *conn)
                .await?;
        let person = person.ok_or_else(|| anyhow::anyhow!("{owner} isn't a member of this tenant"))?;
        let display: String = sqlx::query_scalar("SELECT display_name FROM people WHERE id = ?")
            .bind(&person)
            .fetch_one(&mut *conn)
            .await?;
        let title = match title.map(str::trim) {
            Some(t) if !t.is_empty() => t.to_string(),
            _ => format!("{name}, {display}'s outside agent"),
        };
        let bad = |c: char| c.is_control() || fleetlayer_protocol::ext::hidden(c) || matches!(c, '`' | '\u{2028}' | '\u{2029}');
        anyhow::ensure!(
            title.chars().count() <= MAX_TITLE && !title.chars().any(bad),
            "an outside agent's title is up to {MAX_TITLE} characters, with no control characters or backticks"
        );
        let named = named_in_rows(&mut conn, tenant, &label).await?;
        anyhow::ensure!(
            named.is_empty(),
            "@{label} is already named as a machine in {}: anything written for that machine would cover the new \
             agent. Pick another label, or change those first",
            named.join(", ")
        );
        let id = crate::db::new_id();
        let key = mint(&id);
        let at = now_ms();
        let inserted = sqlx::query(
            "INSERT INTO outside_agents (id, tenant, name, name_norm, label, owner, title, key_hash, created_at, created_by)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(tenant)
        .bind(&name)
        .bind(&name_norm)
        .bind(&label)
        .bind(owner)
        .bind(&title)
        .bind(crate::db::hash(&key))
        .bind(at)
        .bind(by)
        .execute(&mut *conn)
        .await;
        if let Err(e) = inserted {
            let e = anyhow::Error::from(e);
            if let Some(words) = claim_refusal(&e, &format!("@{label}")) {
                anyhow::bail!(words);
            }
            // SQLite names the columns, not the index.
            if format!("{e:#}").contains("UNIQUE constraint failed: outside_agents.tenant, outside_agents.name_norm") {
                anyhow::bail!("{name}@{label} is already an outside agent");
            }
            return Err(e);
        }
        let agent = OutsideAgent {
            id,
            tenant: tenant.into(),
            name,
            label,
            owner: owner.into(),
            title,
            created_at: at,
            created_by: by.into(),
            rotated_at: None,
        };
        crate::people::log(&mut *conn, tenant, by, "outside_agent.add", &agent.address(), &format!("for {owner}"))
            .await?;
        Ok((agent, key))
    }
    .await;
    match result {
        Ok(v) => {
            sqlx::query("COMMIT").execute(&mut *conn).await?;
            Ok(v)
        }
        Err(e) => {
            let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
            Err(e)
        }
    }
}

/// The outside agent at `address` in `tenant`.
pub async fn get(db: &Db, tenant: &str, address: &str) -> anyhow::Result<Option<OutsideAgent>> {
    let (_, name_norm, label) = parse_address(address).map_err(anyhow::Error::msg)?;
    let r = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM outside_agents WHERE tenant = ? AND name_norm = ? AND label = ?"
    )))
    .bind(tenant)
    .bind(name_norm)
    .bind(label)
    .fetch_optional(db)
    .await?;
    Ok(r.as_ref().map(from_row))
}

/// The outside agent at `address` in `tenant`, if `address` is one's: [`get`] for any target, an address that can't
/// be an outside agent's answering None.
pub async fn in_tenant(db: &Db, tenant: &str, address: &str) -> anyhow::Result<Option<OutsideAgent>> {
    if parse_address(address).is_err() {
        return Ok(None);
    }
    get(db, tenant, address).await
}

/// The outside agent with ID `id`, in whatever tenant.
pub async fn by_id(db: &Db, id: &str) -> anyhow::Result<Option<OutsideAgent>> {
    let r = sqlx::query(sqlx::AssertSqlSafe(format!("SELECT {COLUMNS} FROM outside_agents WHERE id = ?")))
        .bind(id)
        .fetch_optional(db)
        .await?;
    Ok(r.as_ref().map(from_row))
}

/// Every outside agent in `tenant`, by address.
pub async fn list(db: &Db, tenant: &str) -> anyhow::Result<Vec<OutsideAgent>> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM outside_agents WHERE tenant = ? ORDER BY label, name_norm"
    )))
    .bind(tenant)
    .fetch_all(db)
    .await?;
    Ok(rows.iter().map(from_row).collect())
}

/// Give `address` a new key, returned once. The old key stops working with the same statement.
pub async fn rotate(db: &Db, tenant: &str, address: &str, by: &str) -> anyhow::Result<String> {
    let agent = get(db, tenant, address).await?.ok_or_else(|| anyhow::anyhow!("no outside agent is {address}"))?;
    let key = mint(&agent.id);
    let mut tx = db.begin().await?;
    sqlx::query("UPDATE outside_agents SET key_hash = ?, rotated_at = ? WHERE id = ? AND tenant = ?")
        .bind(crate::db::hash(&key))
        .bind(now_ms())
        .bind(&agent.id)
        .bind(tenant)
        .execute(&mut *tx)
        .await?;
    crate::people::log(&mut *tx, tenant, by, "outside_agent.rotate", &agent.address(), "").await?;
    tx.commit().await?;
    Ok(key)
}

/// Remove `address`: its key stops working at once. Answers whether there was one.
pub async fn remove(db: &Db, tenant: &str, address: &str, by: &str) -> anyhow::Result<bool> {
    let Some(agent) = get(db, tenant, address).await? else { return Ok(false) };
    let mut tx = db.begin().await?;
    crate::outside_inbox::forget(&mut tx, &agent.id).await?;
    // Its own messages' reply-window rows: kept, they'd name its label as a machine's and refuse adding it again.
    sqlx::query(
        "DELETE FROM message_log WHERE tenant = ?1 AND (lower(from_subject) = lower(?2) OR lower(to_subject) = lower(?2)
         OR lower(from_label) = lower(?2) OR lower(to_label) = lower(?2))",
    )
    .bind(tenant)
    .bind(agent.address())
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM outside_agents WHERE id = ? AND tenant = ?")
        .bind(&agent.id)
        .bind(tenant)
        .execute(&mut *tx)
        .await?;
    crate::people::log(&mut *tx, tenant, by, "outside_agent.remove", &agent.address(), "").await?;
    tx.commit().await?;
    // The deleted messages and answers mustn't wait in the -wal file: the person means them gone.
    sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)").execute(db).await?;
    Ok(true)
}

/// Whether `agent`'s person is still one of its tenant's people. Its key opens nothing once they've left.
pub fn person_present(fleet: &crate::directory::Fleet, agent: &OutsideAgent) -> bool {
    let handle = agent.owner.strip_prefix("person:");
    fleet.tenant(&agent.tenant).is_some_and(|t| handle.is_some_and(|h| t.people.contains_key(h)))
}

/// The outside agent `key` belongs to: its shape and checksum first, then its ID, then its hash compared in constant
/// time.
pub async fn for_key(db: &Db, key: &str) -> anyhow::Result<Option<OutsideAgent>> {
    let Some(id) = key_id(key) else { return Ok(None) };
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS}, key_hash FROM outside_agents WHERE id = ? AND kind = 'outside'"
    )))
    .bind(id)
    .fetch_optional(db)
    .await?;
    let Some(row) = row else { return Ok(None) };
    let stored: String = row.get("key_hash");
    let given = crate::db::hash(key);
    if !bool::from(subtle::ConstantTimeEq::ct_eq(stored.as_bytes(), given.as_bytes())) {
        return Ok(None);
    }
    Ok(Some(from_row(&row)))
}

/// The longest message an outside agent may send, in bytes.
pub const OUTSIDE_AGENT_MAX_TEXT: usize = 16 * 1024;

/// A message from outside agent `agent` (sc-12800) to `to` (`<tab>@<node>`), from the door (`crate::door`), with its ID. The
/// policy decides it like any message, as for one of its person's agents (sc-8177). It always
/// arrives as outside data, under the agent's address and title from the plane's own record: nothing the agent sends
/// sets either.
pub async fn send(
    app: &crate::App,
    agent: &OutsideAgent,
    to: &str,
    text: String,
    client_id: Option<&str>,
) -> Result<String, fleetlayer_protocol::rpc::RpcError> {
    let tenant = agent.tenant.as_str();
    if text.len() > OUTSIDE_AGENT_MAX_TEXT {
        return Err(fleetlayer_protocol::rpc::RpcError::invalid_params(format!(
            "a message from an outside agent is at most {} KiB",
            OUTSIDE_AGENT_MAX_TEXT / 1024
        )));
    }
    if crate::route::split_target(to).is_none() {
        return Err(fleetlayer_protocol::rpc::RpcError::invalid_params(format!("{to} isn't <tab>@<node>")));
    }
    // The message's ID, which the agent gets back and an answer names (sc-12802). A retry under the agent's own ID of
    // one already delivered answers that ID, unchecked: it tells the agent nothing new.
    let id = match crate::outside_inbox::begin(&app.db, agent, client_id, to, &text).await? {
        crate::outside_inbox::Begun::Already(id) => return Ok(id),
        crate::outside_inbox::Begun::Deliver(id) => id,
    };
    let out = match deliver(app, agent, to, text.clone(), &id).await {
        // Allowed, but its session isn't running: it waits for the session (`outside_waiting`), within limits.
        Err(e) if crate::outside_waiting::waitable(&e) => {
            match crate::outside_waiting::hold(&app.db, agent, &id, to, &text).await {
                Ok(()) => return Ok(id),
                Err(e) => Err(e),
            }
        }
        out => out,
    };
    let to_session = crate::db::session_subject(&app.db, tenant, to).await;
    crate::outside_inbox::finish(&app.db, &id, to_session.as_deref(), out.is_ok())
        .await
        .map_err(fleetlayer_protocol::rpc::RpcError::internal)?;
    out.map(|()| id)
}

/// Decide and deliver message `id`: every time, a retry of a failed or waiting one included.
pub(crate) async fn deliver(
    app: &crate::App,
    agent: &OutsideAgent,
    to: &str,
    text: String,
    id: &str,
) -> Result<(), fleetlayer_protocol::rpc::RpcError> {
    let tenant = agent.tenant.as_str();
    let from = agent.address();
    crate::authz::check_why(app, tenant, &from, "message", to, None).await?;
    let rules = crate::session_rules::for_message(app, tenant, &from, to).await?;
    crate::authz::within_limits(app, tenant, &from, to).await?;
    let d = fleetlayer_protocol::link::DeliverRequest {
        name: String::new(),
        delivery_id: id.to_string(),
        deadline_ms: None,
        kind: fleetlayer_protocol::ext::DeliveryKind::Message,
        subkind: None,
        untrusted: true,
        from: fleetlayer_protocol::ext::From {
            label: reply_label(&agent.title, id),
            name: Some(from.clone()),
            ..Default::default()
        },
        text,
        outside_data: true,
        untrusted_sender: true,
        queue: false,
        repeat_key: None,
        outside_token: None,
        address: None,
        usage_notice: false,
        child_last: None,
        session_rules: None,
    };
    crate::session_rules::deliver(app, tenant, &from, to, d, rules).await?;
    Ok(())
}

/// The sender's label on a message from an outside agent: its title and the message's ID, which an answer names
/// (`--reply-to`). A title too long to leave room is cut, never the ID.
fn reply_label(title: &str, id: &str) -> String {
    let hint = format!(" (message {id})");
    let room = fleetlayer_protocol::ext::MAX_NAME.saturating_sub(hint.len());
    let mut cut: String = title.chars().take(room).collect();
    while cut.len() > room {
        cut.pop();
    }
    format!("{cut}{hint}")
}

/// What every route but an outside agent's own answers to one of its keys.
pub const REFUSED: &str = "an outside agent's key works only where outside agents connect, never here";

/// A layer for the API's and the hooks' routers: a request carrying an outside agent's key (as its bearer token, or in
/// its path, where a hook's secret goes) is refused before any route reads it. No route could find the key anyway (it
/// lives in its own table), so this only says so plainly.
pub async fn refuse_keys(req: axum::extract::Request, next: axum::middleware::Next) -> axum::response::Response {
    use axum::response::IntoResponse;
    let bearer = req
        .headers()
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .is_some_and(is_key);
    if bearer || req.uri().path().contains(KEY_PREFIX) {
        return (axum::http::StatusCode::UNAUTHORIZED, REFUSED).into_response();
    }
    next.run(req).await
}

#[cfg(test)]
#[path = "outside_agents_tests.rs"]
mod tests;
