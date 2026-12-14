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
fn random_base62(len: usize) -> String {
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
#[allow(dead_code, reason = "the door outside agents connect through (sc-12801) calls it")]
fn key_id(key: &str) -> Option<&str> {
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
            if format!("{e:#}").contains("outside_agents_address") {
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
    sqlx::query("DELETE FROM outside_agents WHERE id = ? AND tenant = ?")
        .bind(&agent.id)
        .bind(tenant)
        .execute(&mut *tx)
        .await?;
    crate::people::log(&mut *tx, tenant, by, "outside_agent.remove", &agent.address(), "").await?;
    tx.commit().await?;
    Ok(true)
}

/// The outside agent `key` belongs to: its shape and checksum first, then its ID, then its hash compared in constant
/// time.
#[allow(dead_code, reason = "the door outside agents connect through (sc-12801) calls it")]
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
#[allow(dead_code, reason = "the door outside agents connect through (sc-12801) calls it")]
pub const OUTSIDE_AGENT_MAX_TEXT: usize = 16 * 1024;

/// A message from outside agent `agent` (sc-12800) to `to` (`<tab>@<node>`), for the door it connects through. The
/// policy decides it like any message, and a permit takes an outside agent in only where it names it. It always
/// arrives as outside data, under the agent's address and title from the plane's own record: nothing the agent sends
/// sets either.
#[allow(dead_code, reason = "the door outside agents connect through (sc-12801) calls it")]
pub async fn send(
    app: &crate::App,
    agent: &OutsideAgent,
    to: &str,
    text: String,
) -> Result<fleetlayer_protocol::ext::Delivered, fleetlayer_protocol::rpc::RpcError> {
    let tenant = agent.tenant.as_str();
    let from = agent.address();
    if text.len() > OUTSIDE_AGENT_MAX_TEXT {
        return Err(fleetlayer_protocol::rpc::RpcError::invalid_params(format!(
            "a message from an outside agent is at most {} KiB",
            OUTSIDE_AGENT_MAX_TEXT / 1024
        )));
    }
    if crate::route::split_target(to).is_none() {
        return Err(fleetlayer_protocol::rpc::RpcError::invalid_params(format!("{to} isn't <tab>@<node>")));
    }
    crate::authz::check_why(app, tenant, &from, "message", to, None).await?;
    let rules = crate::session_rules::for_message(app, tenant, &from, to).await?;
    crate::authz::within_limits(app, tenant, &from, to).await?;
    let d = fleetlayer_protocol::link::DeliverRequest {
        name: String::new(),
        delivery_id: format!("{}-{}", agent.id, jiff::Timestamp::now().as_millisecond()),
        deadline_ms: None,
        kind: fleetlayer_protocol::ext::DeliveryKind::Message,
        subkind: None,
        untrusted: true,
        from: fleetlayer_protocol::ext::From {
            label: agent.title.clone(),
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
    crate::session_rules::deliver(app, tenant, &from, to, d, rules).await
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
