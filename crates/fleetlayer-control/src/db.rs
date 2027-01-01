//! The control plane's store: SQLite through sqlx, migrations in `migrations/`. Every query is scoped to a tenant.

use std::path::Path;
use std::time::Duration;

use sha2::{Digest, Sha256};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sqlx::{Row, SqlitePool};

pub type Db = SqlitePool;

mod commits;
pub use commits::*;

pub const DEFAULT_TENANT: &str = "default";

/// The scope of a token that reads the key log's subjects (`GET /v1/key-log/subjects`) and nothing else: an unattended
/// key log monitor's (sc-12369). It has no `api::Scope`, so every other route refuses it.
pub const KEY_LOG_SCOPE: &str = "key-log";

/// How long a statement waits for another connection's write lock before failing with "database is locked".
pub const BUSY_TIMEOUT: Duration = Duration::from_secs(15);
/// The pause between batches of a prune, for the writes waiting behind it.
pub(crate) const PRUNE_PAUSE: Duration = Duration::from_millis(200);

/// Open the database for the server and commands that change it: created if missing, migrated.
pub async fn open(path: &Path) -> anyhow::Result<Db> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let opts = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        // Free pages can be given back to the disk (`vacuum`, sc-12254): set before WAL, so a new database starts
        // with it; an existing one keeps its mode until a VACUUM (`vacuum::at_start`, `fleetlayer-control vacuum`).
        .auto_vacuum(sqlx::sqlite::SqliteAutoVacuum::Incremental)
        .journal_mode(SqliteJournalMode::Wal)
        .busy_timeout(BUSY_TIMEOUT)
        // In WAL mode, NORMAL syncs at checkpoints rather than at every commit: a commit no longer waits for the disk
        // to flush. On a busy disk each fsync took up to 0.7 s, every write queued behind the one before, and requests
        // ran into "database is locked". The database stays consistent through a power cut; the last commits before
        // one may be lost.
        .synchronous(sqlx::sqlite::SqliteSynchronous::Normal)
        // Commits never checkpoint the WAL themselves: one that did paid for both files' fsyncs, up to 3 s for a
        // one-row insert (sc-11912). The server checkpoints in the background (`checkpoint::run`); a command's writes
        // are checkpointed by the server, or when the last connection closes.
        .pragma("wal_autocheckpoint", "0")
        // After a checkpoint lets the WAL start over, its file is cut back to this rather than kept at its largest.
        .pragma("journal_size_limit", "67108864")
        .foreign_keys(true);
    let db = SqlitePoolOptions::new().max_connections(8).connect_with(opts).await?;
    refuse_newer(&db, path).await?;
    sqlx::migrate!("./migrations").run(&db).await?;
    Ok(db)
}

/// A database a newer fleetlayer-control has migrated (an image rolled back past a migration) is refused at start,
/// saying so, rather than with sqlx's "migration N was previously applied but is missing" on every restart.
async fn refuse_newer(db: &Db, path: &Path) -> anyhow::Result<()> {
    let known = sqlx::migrate!("./migrations").migrations.iter().map(|m| m.version).max().unwrap_or(0);
    // A new database has no table yet: nothing to compare.
    let Ok(newest) = sqlx::query_as::<_, (i64, String)>(
        "SELECT version, description FROM _sqlx_migrations WHERE success ORDER BY version DESC LIMIT 1",
    )
    .fetch_optional(db)
    .await
    else {
        return Ok(());
    };
    if let Some((version, description)) = newest.filter(|(v, _)| *v > known) {
        anyhow::bail!(
            "the database at {} was migrated by a newer fleetlayer-control (its newest migration is {version:04} \
             \"{description}\"; this {} knows up to {known:04}), so this one won't start on it. Run the newer build \
             again, or restore the backup taken before that upgrade (control-pre-<commit>.db) to run this one",
            path.display(),
            fleetlayer_protocol::build::VERSION_LINE
        );
    }
    Ok(())
}

/// Open the database for a command that only reads (`audit verify`, `acl explain`, the lists), next to a running
/// server: no migrations and no journal-mode change (both take the write lock, and held the server's audit writes up
/// past their timeout), and `query_only`, so nothing here can write. Not SQLite's read-only mode: a WAL reader must be
/// able to create the `-shm` file when the server isn't running. Refuses a database whose schema isn't this
/// version's, rather than misreading it.
pub async fn open_read_only(path: &Path) -> anyhow::Result<Db> {
    anyhow::ensure!(path.exists(), "no control plane database at {}", path.display());
    let opts = SqliteConnectOptions::new().filename(path).busy_timeout(BUSY_TIMEOUT).pragma("query_only", "ON");
    let db = SqlitePoolOptions::new().max_connections(2).connect_with(opts).await?;
    check_schema(&db, path).await?;
    Ok(db)
}

/// The newest migration this build has, and the database's.
async fn check_schema(db: &Db, path: &Path) -> anyhow::Result<()> {
    let expected = sqlx::migrate!("./migrations").migrations.iter().map(|m| m.version).max().unwrap_or(0);
    let have: Option<i64> = sqlx::query_scalar("SELECT MAX(version) FROM _sqlx_migrations WHERE success")
        .fetch_one(db)
        .await
        .map_err(|_| anyhow::anyhow!("{} isn't a control plane database (it has no schema)", path.display()))?;
    let have = have.unwrap_or(0);
    anyhow::ensure!(
        have >= expected,
        "the database at {} has an older schema ({have}) than this fleetlayer-control expects ({expected}): \
         start the new server once (it migrates the database), then run this again",
        path.display()
    );
    anyhow::ensure!(
        have == expected,
        "the database at {} has a newer schema ({have}) than this fleetlayer-control knows ({expected}): \
         use the same version as the server",
        path.display()
    );
    Ok(())
}

/// Whether an error is SQLite's "database is busy" or "locked" (another connection holds the lock), which a retry
/// can get past.
pub fn is_busy(e: &anyhow::Error) -> bool {
    e.chain().any(|c| match c.downcast_ref::<sqlx::Error>() {
        Some(sqlx::Error::Database(d)) => {
            d.code().and_then(|c| c.parse::<i64>().ok()).is_some_and(|c| matches!(c & 0xff, 5 | 6))
        }
        _ => false,
    })
}

/// A database in memory: for tests, and commands that read only their own files (`acl test`).
pub async fn open_memory() -> anyhow::Result<Db> {
    let db = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await?;
    sqlx::migrate!("./migrations").run(&db).await?;
    Ok(db)
}

pub fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

pub fn hash(secret: &str) -> String {
    hex::encode(Sha256::digest(secret.as_bytes()))
}

/// A random secret: 32 bytes as hex.
pub fn new_secret() -> String {
    let bytes: [u8; 32] = rand::random();
    hex::encode(bytes)
}

/// A short random ID: 8 bytes as hex.
pub fn new_id() -> String {
    let bytes: [u8; 8] = rand::random();
    hex::encode(bytes)
}

// ---------------------------------------------------------------- nodes

/// Enrol a node: returns its token, shown once. Enrolling a name again replaces its token.
pub async fn enrol(db: &Db, tenant: &str, name: &str) -> anyhow::Result<String> {
    anyhow::ensure!(valid_name(name), "a node name is letters, digits, - and _ (got {name:?})");
    let token = format!("fln_{}", new_secret());
    sqlx::query(
        "INSERT INTO nodes (tenant, name, token_hash, created_at, enrolment) VALUES (?, ?, ?, ?, ?)
         ON CONFLICT (tenant, name) DO UPDATE SET token_hash = excluded.token_hash, public_key = NULL, pq_public_key = NULL,
         sign_key = NULL, sign_key_proven = 0,
         enrolment = excluded.enrolment, pending_token_hash = NULL",
    )
    .bind(tenant)
    .bind(name)
    .bind(hash(&token))
    .bind(now_ms())
    .bind(crate::node_tokens::new_enrolment())
    .execute(db)
    .await
    .map_err(|e| {
        let e = anyhow::Error::from(e);
        match crate::outside_agents::claim_refusal(&e, name) {
            Some(words) => e.context(words),
            None => e,
        }
    })?;
    Ok(token)
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The node a token belongs to: (tenant, name). A token a rotation sent it counts, and becomes its token
/// (`node_tokens::node_for_token`).
pub async fn node_for_token(db: &Db, token: &str) -> anyhow::Result<Option<(String, String)>> {
    crate::node_tokens::node_for_token(db, token).await
}

/// Record a node's post-quantum public key the first time; afterwards, only the same key is accepted.
pub async fn check_pq_key(db: &Db, tenant: &str, name: &str, key: &str) -> anyhow::Result<Result<(), String>> {
    let row = sqlx::query("SELECT pq_public_key FROM nodes WHERE tenant = ? AND name = ?")
        .bind(tenant)
        .bind(name)
        .fetch_one(db)
        .await?;
    match row.get::<Option<String>, _>(0) {
        None => {
            sqlx::query("UPDATE nodes SET pq_public_key = ? WHERE tenant = ? AND name = ?")
                .bind(key)
                .bind(tenant)
                .bind(name)
                .execute(db)
                .await?;
            Ok(Ok(()))
        }
        Some(k) if k == key => Ok(Ok(())),
        Some(_) => Ok(Err(format!(
            "node {name} presented a different post-quantum key than the one it had; if it was rebuilt, enrol it \
             again with fleetlayer admin node add {name}"
        ))),
    }
}

/// Record a node's sign key (Ed25519, base64url) the first time; afterwards, only the same key is accepted. Links pin
/// through [`check_sign_key_for`], with their token.
#[cfg(test)]
pub async fn check_sign_key(db: &Db, tenant: &str, name: &str, key: &str) -> anyhow::Result<Result<(), String>> {
    check_sign_key_for(db, tenant, name, key, None).await
}

/// [`check_sign_key`], pinning a first key only while one of `tokens` (hashes: the link's) is still the node's, in
/// the same statement (sc-10329): a join that drops the pin between a link's token check and its pin must not let a
/// link of the old token pin a key of its own.
pub async fn check_sign_key_for(
    db: &Db,
    tenant: &str,
    name: &str,
    key: &str,
    tokens: Option<&[String]>,
) -> anyhow::Result<Result<(), String>> {
    let done = match tokens {
        None => {
            sqlx::query("UPDATE nodes SET sign_key = ? WHERE tenant = ? AND name = ? AND sign_key IS NULL")
                .bind(key)
                .bind(tenant)
                .bind(name)
                .execute(db)
                .await?
        }
        // No token of its own: it pins nothing.
        Some([]) => sqlx::sqlite::SqliteQueryResult::default(),
        // A link counts as at most two tokens: the one it linked with, and the newest a rotation sent over it.
        Some(t) => {
            let (a, b) = (&t[0], t.get(1).unwrap_or(&t[0]));
            sqlx::query(
                "UPDATE nodes SET sign_key = ? WHERE tenant = ? AND name = ? AND sign_key IS NULL
                   AND (token_hash IN (?, ?) OR pending_token_hash IN (?, ?))",
            )
            .bind(key)
            .bind(tenant)
            .bind(name)
            .bind(a)
            .bind(b)
            .bind(a)
            .bind(b)
            .execute(db)
            .await?
        }
    };
    if done.rows_affected() == 1 || node_sign_key(db, tenant, name).await?.as_deref() == Some(key) {
        // Its history, for `audit verify` (kept again each time, in case the first try stopped half-way).
        let kid = crate::node_statements::kid(key).map_err(|e| anyhow::anyhow!(e))?;
        sqlx::query("INSERT OR IGNORE INTO node_sign_keys (tenant, node, kid, key, first_seen) VALUES (?, ?, ?, ?, ?)")
            .bind(tenant)
            .bind(name)
            .bind(kid)
            .bind(key)
            .bind(now_ms())
            .execute(db)
            .await?;
        return Ok(Ok(()));
    }
    Ok(Err(format!(
        "node {name} presented a different sign key than the one it had; if it was rebuilt or restored, let it join \
         again (a join token from fleetlayer admin node join-token {name}, or the machines plugin's resume) or \
         enrol it again with fleetlayer admin node add {name}"
    )))
}

/// A node's sign key, once its hello named one.
pub async fn node_sign_key(db: &Db, tenant: &str, name: &str) -> anyhow::Result<Option<String>> {
    Ok(sqlx::query_scalar("SELECT sign_key FROM nodes WHERE tenant = ? AND name = ?")
        .bind(tenant)
        .bind(name)
        .fetch_optional(db)
        .await?
        .flatten())
}

/// Whether node `name` is enrolled.
pub async fn node_exists(db: &Db, tenant: &str, name: &str) -> anyhow::Result<bool> {
    Ok(sqlx::query_scalar::<_, i64>("SELECT 1 FROM nodes WHERE tenant = ? AND name = ?")
        .bind(tenant)
        .bind(name)
        .fetch_optional(db)
        .await?
        .is_some())
}

/// Whether a hello of `name`'s has proved it holds its sign key: from then on every hello must (sc-10343).
pub async fn sign_key_proven(db: &Db, tenant: &str, name: &str) -> anyhow::Result<bool> {
    Ok(sqlx::query_scalar::<_, i64>("SELECT sign_key_proven FROM nodes WHERE tenant = ? AND name = ?")
        .bind(tenant)
        .bind(name)
        .fetch_optional(db)
        .await?
        .is_some_and(|p| p != 0))
}

/// A hello of `name`'s proved it holds its sign key: every later one must too.
pub async fn set_sign_key_proven(db: &Db, tenant: &str, name: &str) -> anyhow::Result<()> {
    sqlx::query("UPDATE nodes SET sign_key_proven = 1 WHERE tenant = ? AND name = ? AND sign_key_proven = 0")
        .bind(tenant)
        .bind(name)
        .execute(db)
        .await?;
    Ok(())
}

/// Record a node's public key the first time; afterwards, only the same key is accepted. Err names the mismatch.
pub async fn check_key(db: &Db, tenant: &str, name: &str, key: &str) -> anyhow::Result<Result<(), String>> {
    let row = sqlx::query("SELECT public_key FROM nodes WHERE tenant = ? AND name = ?")
        .bind(tenant)
        .bind(name)
        .fetch_one(db)
        .await?;
    match row.get::<Option<String>, _>(0) {
        None => {
            sqlx::query("UPDATE nodes SET public_key = ? WHERE tenant = ? AND name = ?")
                .bind(key)
                .bind(tenant)
                .bind(name)
                .execute(db)
                .await?;
            Ok(Ok(()))
        }
        Some(k) if k == key => Ok(Ok(())),
        Some(k) => Ok(Err(format!(
            "node {name} presented a different key than the one it enrolled with ({k}); if it was rebuilt, enrol it \
             again with fleetlayer admin node add {name}"
        ))),
    }
}

/// A linked node answered: it's still here.
pub async fn node_alive(db: &Db, tenant: &str, name: &str) -> anyhow::Result<()> {
    sqlx::query("UPDATE nodes SET last_seen_at = ? WHERE tenant = ? AND name = ?")
        .bind(now_ms())
        .bind(tenant)
        .bind(name)
        .execute(db)
        .await?;
    Ok(())
}

pub async fn node_seen(
    db: &Db,
    tenant: &str,
    name: &str,
    machine: &str,
    user: &str,
    version: &str,
    commit: Option<&str>,
) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE nodes SET machine = ?, user_name = ?, version = ?, build_commit = ?, last_seen_at = ?
         WHERE tenant = ? AND name = ?",
    )
    .bind(machine)
    .bind(user)
    .bind(version)
    .bind(commit.filter(|c| c.len() <= 40 && c.chars().all(|x| x.is_ascii_hexdigit())))
    .bind(now_ms())
    .bind(tenant)
    .bind(name)
    .execute(db)
    .await?;
    Ok(())
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeRow {
    pub name: String,
    pub machine: Option<String>,
    pub user: Option<String>,
    pub version: Option<String>,
    /// The commit its build was made from, when it said.
    pub commit: Option<String>,
    pub created_at: i64,
    pub last_seen_at: Option<i64>,
    pub public_key: Option<String>,
    /// Its post-quantum key (`age1pq1…`), once it has presented one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pq_public_key: Option<String>,
    /// Its signing key (Ed25519, base64url), once it has presented one: what sealed summaries are signed with.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sign_key: Option<String>,
    /// Why its version breaks features with this control plane (below [`crate::node_floor::NODE_FLOOR`]), if it does.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version_problem: Option<String>,
}

pub async fn nodes(db: &Db, tenant: &str) -> anyhow::Result<Vec<NodeRow>> {
    let rows = sqlx::query(
        "SELECT name, machine, user_name, version, created_at, last_seen_at, public_key, build_commit, pq_public_key,
                sign_key
         FROM nodes WHERE tenant = ? ORDER BY name",
    )
    .bind(tenant)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| NodeRow {
            version_problem: crate::node_floor::version_problem(r.get::<Option<String>, _>(3).as_deref()),
            name: r.get(0),
            machine: r.get(1),
            user: r.get(2),
            version: r.get(3),
            commit: r.get(7),
            created_at: r.get(4),
            last_seen_at: r.get(5),
            public_key: r.get(6),
            pq_public_key: r.get(8),
            sign_key: r.get(9),
        })
        .collect())
}

pub async fn remove_node(db: &Db, tenant: &str, name: &str) -> anyhow::Result<bool> {
    let n = sqlx::query("DELETE FROM nodes WHERE tenant = ? AND name = ?").bind(tenant).bind(name).execute(db).await?;
    // Its join tokens and rotations go with it: a join token made before can't bring it back.
    sqlx::query("DELETE FROM join_tokens WHERE tenant = ? AND node = ?").bind(tenant).bind(name).execute(db).await?;
    sqlx::query("DELETE FROM token_rotations WHERE tenant = ? AND node = ?")
        .bind(tenant)
        .bind(name)
        .execute(db)
        .await?;
    sqlx::query("DELETE FROM sessions WHERE tenant = ? AND node = ?").bind(tenant).bind(name).execute(db).await?;
    crate::authz::forget_node_sealing(db, tenant, name).await?;
    crate::pair_asks::forget_node(db, tenant, name).await?;
    // A provisioned machine's record too: a node made by hand under the name later is nobody's machine.
    sqlx::query("DELETE FROM provisioned_nodes WHERE tenant = ? AND node = ?")
        .bind(tenant)
        .bind(name)
        .execute(db)
        .await?;
    // And the machines its sessions asked for are no longer theirs: a session of the same name on a later node of
    // this name is someone else's.
    sqlx::query(
        "UPDATE provisioned_nodes SET requested_by = NULL
         WHERE tenant = ?1 AND substr(requested_by, -length(?2) - 1) = '@' || ?2",
    )
    .bind(tenant)
    .bind(name)
    .execute(db)
    .await?;
    Ok(n.rows_affected() > 0)
}

// ---------------------------------------------------------------- API tokens

/// Add an API token (`read`, `admin`, `send`: a service that only sends messages, as `service:<name>`, or `approve`:
/// a deck that decides approvals, owned by `owner`, `person:<handle>`): returns it, shown once. Adding a name again
/// replaces its token.
#[cfg(test)]
pub async fn add_token(db: &Db, tenant: &str, name: &str, scope: &str) -> anyhow::Result<String> {
    add_scoped_token(db, tenant, name, scope, None, None).await
}

/// A channel pattern a read token may be scoped to: a channel name, or one ending in `*` (`rooms.*`). Only `*` would
/// scope nothing.
pub fn valid_channel_pattern(p: &str) -> bool {
    let stem = p.strip_suffix('*').unwrap_or(p);
    !stem.is_empty() && !stem.contains('*') && stem.chars().all(|c| c.is_ascii_alphanumeric() || "._-:/".contains(c))
}

/// `view_token_at_start`: the view token `name` whose SHA-256 (hex) `file` holds, added, or its hash replaced when it
/// changed. Nothing when the file isn't there; refused when a token of that name has another scope, so a file can
/// never make or change anything but a view token.
pub async fn view_token_at_start(db: &Db, tenant: &str, name: &str, file: &std::path::Path) -> anyhow::Result<()> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            tracing::warn!(name, file = %file.display(), "view_token_at_start: no token hash, so no view token");
            return Ok(());
        }
        Err(e) => anyhow::bail!("view_token_at_start: reading {}: {e}", file.display()),
    };
    let token_hash = text.trim().to_ascii_lowercase();
    anyhow::ensure!(
        token_hash.len() == 64 && token_hash.bytes().all(|b| b.is_ascii_hexdigit()),
        "view_token_at_start: {} holds no SHA-256 (64 hex digits)",
        file.display()
    );
    let scope: Option<String> = sqlx::query_scalar("SELECT scope FROM api_tokens WHERE tenant = ? AND name = ?")
        .bind(tenant)
        .bind(name)
        .fetch_optional(db)
        .await?;
    if let Some(s) = scope.filter(|s| s != "view") {
        // Logged, never fatal: a control plane that wouldn't start couldn't be asked to rename the token.
        tracing::error!(name, scope = %s, "view_token_at_start: a token of this name has another scope, so it's left as it is and no view token is set: rename one of them");
        return Ok(());
    }
    let changed = sqlx::query(
        "INSERT INTO api_tokens (tenant, name, token_hash, scope, created_at) VALUES (?, ?, ?, 'view', ?)
         ON CONFLICT (tenant, name) DO UPDATE SET token_hash = excluded.token_hash, owner = NULL, channels = NULL
         WHERE api_tokens.scope = 'view' AND api_tokens.token_hash != excluded.token_hash",
    )
    .bind(tenant)
    .bind(name)
    .bind(&token_hash)
    .bind(now_ms())
    .execute(db)
    .await?
    .rows_affected();
    if changed > 0 {
        tracing::info!(name, "view_token_at_start: the view token is set from its hash");
    }
    Ok(())
}

/// Add a token. An approve token needs an `owner`, who it decides as; a read token may have one, and then reads only
/// what that person may read, on `channels` when given (sc-7961).
pub async fn add_scoped_token(
    db: &Db,
    tenant: &str,
    name: &str,
    scope: &str,
    owner: Option<&str>,
    channels: Option<&[String]>,
) -> anyhow::Result<String> {
    anyhow::ensure!(valid_name(name), "a token name is letters, digits, - and _");
    anyhow::ensure!(
        matches!(scope, "read" | "admin" | "send" | "approve" | "delegate" | "speak" | "view" | KEY_LOG_SCOPE),
        "a scope is read, admin, send, approve, delegate, speak, view or key-log"
    );
    anyhow::ensure!(
        scope != "approve" || owner.is_some(),
        "an approve token needs an owner (--owner <handle>: who it approves as)"
    );
    anyhow::ensure!(
        matches!(scope, "approve" | "read") || owner.is_none(),
        "only an approve or read token has an owner"
    );
    if let Some(list) = channels {
        anyhow::ensure!(scope == "read" && owner.is_some(), "only a read token with an --owner is scoped to channels");
        anyhow::ensure!(!list.is_empty(), "name at least one channel, or leave --channel off for every channel");
        for c in list {
            anyhow::ensure!(
                valid_channel_pattern(c),
                "'{c}' isn't a channel pattern: a channel name, or one ending in * (rooms.*); leave --channel off \
                 for every channel"
            );
        }
    }
    let channels = channels.map(serde_json::to_string).transpose()?;
    let token = format!("flt_{}", new_secret());
    sqlx::query(
        "INSERT INTO api_tokens (tenant, name, token_hash, scope, created_at, owner, channels)
         VALUES (?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (tenant, name) DO UPDATE SET token_hash = excluded.token_hash, scope = excluded.scope,
         owner = excluded.owner, channels = excluded.channels",
    )
    .bind(tenant)
    .bind(name)
    .bind(hash(&token))
    .bind(scope)
    .bind(now_ms())
    .bind(owner)
    .bind(channels)
    .execute(db)
    .await?;
    Ok(token)
}

/// An API token's tenant, scope, name and owner.
pub async fn token_owner(db: &Db, token: &str) -> anyhow::Result<Option<(String, String, String, Option<String>)>> {
    let row = sqlx::query("SELECT tenant, scope, name, owner FROM api_tokens WHERE token_hash = ?")
        .bind(hash(token))
        .fetch_optional(db)
        .await?;
    Ok(row.map(|r| (r.get(0), r.get(1), r.get(2), r.get(3))))
}

/// A read token's scope: its owner (a person ID) and channel patterns, when it has them. None for any other token.
pub async fn read_token_scope(db: &Db, token: &str) -> anyhow::Result<Option<(Option<String>, Option<Vec<String>>)>> {
    let row = sqlx::query("SELECT owner, channels FROM api_tokens WHERE token_hash = ? AND scope = 'read'")
        .bind(hash(token))
        .fetch_optional(db)
        .await?;
    Ok(row.map(|r| {
        let channels: Option<String> = r.get(1);
        // A list that can't be read scopes to nothing, never to every channel.
        (r.get(0), channels.map(|c| serde_json::from_str(&c).unwrap_or_default()))
    }))
}

/// The tenant and scope of an API token.
pub async fn token_scope(db: &Db, token: &str) -> anyhow::Result<Option<(String, String)>> {
    Ok(token_info(db, token).await?.map(|(tenant, scope, _)| (tenant, scope)))
}

/// A token's tenant, scope and name.
pub async fn token_info(db: &Db, token: &str) -> anyhow::Result<Option<(String, String, String)>> {
    let row = sqlx::query("SELECT tenant, scope, name FROM api_tokens WHERE token_hash = ?")
        .bind(hash(token))
        .fetch_optional(db)
        .await?;
    Ok(row.map(|r| (r.get(0), r.get(1), r.get(2))))
}

pub async fn tokens(db: &Db, tenant: &str) -> anyhow::Result<Vec<(String, String, i64)>> {
    let rows = sqlx::query("SELECT name, scope, created_at FROM api_tokens WHERE tenant = ? ORDER BY name")
        .bind(tenant)
        .fetch_all(db)
        .await?;
    Ok(rows.into_iter().map(|r| (r.get(0), r.get(1), r.get(2))).collect())
}

pub async fn remove_token(db: &Db, tenant: &str, name: &str) -> anyhow::Result<bool> {
    let r =
        sqlx::query("DELETE FROM api_tokens WHERE tenant = ? AND name = ?").bind(tenant).bind(name).execute(db).await?;
    Ok(r.rows_affected() > 0)
}

/// The node a session was last seen on.
pub async fn session_node(db: &Db, tenant: &str, session_id: &str) -> anyhow::Result<Option<String>> {
    let row =
        sqlx::query("SELECT node FROM sessions WHERE tenant = ? AND session_id = ? ORDER BY updated_at DESC LIMIT 1")
            .bind(tenant)
            .bind(session_id)
            .fetch_optional(db)
            .await?;
    Ok(row.map(|r| r.get(0)))
}

// ---------------------------------------------------------------- sessions

/// Replace a node's sessions with the list it pushed.
pub async fn replace_sessions(db: &Db, tenant: &str, node: &str, sessions: &[serde_json::Value]) -> anyhow::Result<()> {
    // A prompt or a question may have come or gone: the phones' badges are looked at again (sc-12464).
    crate::push::nudge_badges();
    let mut tx = db.begin().await?;
    sqlx::query("DELETE FROM sessions WHERE tenant = ? AND node = ?").bind(tenant).bind(node).execute(&mut *tx).await?;
    for s in sessions {
        let Some(id) = s.get("sessionId").and_then(|v| v.as_str()) else { continue };
        sqlx::query(
            "INSERT OR REPLACE INTO sessions (tenant, node, session_id, data, updated_at) VALUES (?, ?, ?, ?, ?)",
        )
        .bind(tenant)
        .bind(node)
        .bind(id)
        .bind(s.to_string())
        .bind(now_ms())
        .execute(&mut *tx)
        .await?;
        remember_name(&mut *tx, tenant, node, id, s).await?;
    }
    tx.commit().await?;
    // A name not seen for a year is forgotten.
    sqlx::query("DELETE FROM session_names WHERE seen_at < ?")
        .bind(now_ms() - 365 * 24 * 3600 * 1000)
        .execute(db)
        .await?;
    Ok(())
}

/// Keep the tab name a session goes by, so it's still known once the session ends.
async fn remember_name<'e>(
    exec: impl sqlx::Executor<'e, Database = sqlx::Sqlite>,
    tenant: &str,
    node: &str,
    id: &str,
    s: &serde_json::Value,
) -> anyhow::Result<()> {
    let Some(tab) = s["meta"]["tab"].as_str().filter(|t| !t.is_empty()) else { return Ok(()) };
    sqlx::query(
        "INSERT INTO session_names (tenant, node, session_id, tab, seen_at, cwd) VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT (tenant, node, session_id, tab) DO UPDATE SET seen_at = excluded.seen_at,
         cwd = COALESCE(excluded.cwd, session_names.cwd)",
    )
    .bind(tenant)
    .bind(node)
    .bind(id)
    .bind(tab)
    .bind(now_ms())
    .bind(s["cwd"].as_str().filter(|c| !c.is_empty()))
    .execute(exec)
    .await?;
    Ok(())
}

/// Every tab name session `id` on `node` has gone by, ended or not.
pub async fn recorded_tabs(db: &Db, tenant: &str, node: &str, id: &str) -> anyhow::Result<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT tab FROM session_names WHERE tenant = ? AND node = ? AND session_id = ? ORDER BY seen_at DESC",
    )
    .bind(tenant)
    .bind(node)
    .bind(id)
    .fetch_all(db)
    .await?)
}

/// The sessions on `node` that went by the tab name `tab` at some point, most recently seen first.
/// [`sessions_named`], with the folder each worked in when it's known: `(session ID, cwd)`, most recently seen first.
pub async fn sessions_named_in(
    db: &Db,
    tenant: &str,
    node: &str,
    tab: &str,
) -> anyhow::Result<Vec<(String, Option<String>)>> {
    let rows = sqlx::query(
        "SELECT session_id, cwd FROM session_names WHERE tenant = ? AND node = ? AND tab = ? ORDER BY seen_at DESC",
    )
    .bind(tenant)
    .bind(node)
    .bind(tab)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|r| (r.get(0), r.get(1))).collect())
}

/// `<session id>@<node>` for a subject that is one session the plane knows now, named by its ID or its tab; `None` for
/// anything else (a sender with no session, a service, a tab no running session or more than one has), which callers
/// keep as it is. What the plane stores in place of a tab (sc-9581), so a record follows the session through renames
/// and never passes to another session that takes the same tab later. A tab matches only a running session: an ended
/// one its node still lists isn't the tab's session any more.
pub async fn session_subject(db: &Db, tenant: &str, subject: &str) -> Option<String> {
    let (name, node) = subject.rsplit_once('@')?;
    if name.is_empty() || name == "-" || name.contains([':', '@']) {
        return None;
    }
    let by_id: Option<i64> =
        sqlx::query_scalar("SELECT 1 FROM sessions WHERE tenant = ? AND node = ? AND session_id = ?")
            .bind(tenant)
            .bind(node)
            .bind(name)
            .fetch_optional(db)
            .await
            .ok()?;
    if by_id.is_some() {
        return Some(subject.to_string());
    }
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT session_id FROM sessions WHERE tenant = ? AND node = ? AND json_extract(data, '$.meta.tab') = ?
           AND session_id != '' AND json_extract(data, '$.ended') IS NULL
           AND COALESCE(json_extract(data, '$.meta.running'), 1) != 0 LIMIT 2",
    )
    .bind(tenant)
    .bind(node)
    .bind(name)
    .fetch_all(db)
    .await
    .ok()?;
    match ids.as_slice() {
        [id] => Some(format!("{id}@{node}")),
        _ => None,
    }
}

/// Where to reach a subject [`session_subject`] stored: `<tab>@<node>` while that session runs under a tab, so the
/// policy and delivery see the name rules are written for; otherwise the subject unchanged (`<id>@<node>`, which only
/// that session answers to, never a later session in its old tab).
pub async fn session_name(db: &Db, tenant: &str, subject: &str) -> String {
    running_name(db, tenant, subject).await.unwrap_or_else(|| subject.to_string())
}

/// Where to reach the session `<id>@<node>` while its node lists it running: `<tab>@<node>` under a tab, the subject
/// itself without one (a session whose names are sealed, sc-9581); None when it isn't running.
pub async fn running_name(db: &Db, tenant: &str, subject: &str) -> Option<String> {
    let (id, node) = subject.rsplit_once('@')?;
    // Running: not ended, and not marked `running: false`.
    let tab: Option<Option<String>> = sqlx::query_scalar(
        "SELECT json_extract(data, '$.meta.tab') FROM sessions WHERE tenant = ? AND node = ? AND session_id = ?
           AND json_extract(data, '$.ended') IS NULL AND COALESCE(json_extract(data, '$.meta.running'), 1) != 0",
    )
    .bind(tenant)
    .bind(node)
    .bind(id)
    .fetch_optional(db)
    .await
    .ok()?;
    match tab? {
        Some(t) if !t.is_empty() => Some(format!("{t}@{node}")),
        // An unnamed pane's `@…` isn't an address anything reaches it by.
        _ if id.starts_with('@') => None,
        _ => Some(subject.to_string()),
    }
}

pub async fn sessions_named(db: &Db, tenant: &str, node: &str, tab: &str) -> anyhow::Result<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT session_id FROM session_names WHERE tenant = ? AND node = ? AND tab = ? ORDER BY seen_at DESC",
    )
    .bind(tenant)
    .bind(node)
    .bind(tab)
    .fetch_all(db)
    .await?)
}

pub async fn upsert_session(db: &Db, tenant: &str, node: &str, s: &serde_json::Value) -> anyhow::Result<()> {
    crate::push::nudge_badges();
    let Some(id) = s.get("sessionId").and_then(|v| v.as_str()) else { return Ok(()) };
    remember_name(db, tenant, node, id, s).await?;
    sqlx::query("INSERT OR REPLACE INTO sessions (tenant, node, session_id, data, updated_at) VALUES (?, ?, ?, ?, ?)")
        .bind(tenant)
        .bind(node)
        .bind(id)
        .bind(s.to_string())
        .bind(now_ms())
        .execute(db)
        .await?;
    Ok(())
}

pub async fn remove_session(db: &Db, tenant: &str, node: &str, id: &str) -> anyhow::Result<()> {
    sqlx::query("DELETE FROM sessions WHERE tenant = ? AND node = ? AND session_id = ?")
        .bind(tenant)
        .bind(node)
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// One node's sessions in `tenant` (node names are unique only within a tenant).
pub async fn node_sessions(db: &Db, tenant: &str, node: &str) -> anyhow::Result<Vec<serde_json::Value>> {
    let rows = sqlx::query("SELECT data FROM sessions WHERE tenant = ? AND node = ? ORDER BY session_id")
        .bind(tenant)
        .bind(node)
        .fetch_all(db)
        .await?;
    Ok(rows.into_iter().filter_map(|r| serde_json::from_str(&r.get::<String, _>(0)).ok()).collect())
}

/// One session as its node last pushed it.
pub async fn session_data(db: &Db, tenant: &str, node: &str, id: &str) -> anyhow::Result<Option<serde_json::Value>> {
    let row: Option<String> =
        sqlx::query_scalar("SELECT data FROM sessions WHERE tenant = ? AND node = ? AND session_id = ?")
            .bind(tenant)
            .bind(node)
            .bind(id)
            .fetch_optional(db)
            .await?;
    Ok(row.and_then(|d| serde_json::from_str(&d).ok()))
}

pub async fn sessions(db: &Db, tenant: &str) -> anyhow::Result<Vec<(String, serde_json::Value)>> {
    let rows = sqlx::query("SELECT node, data FROM sessions WHERE tenant = ? ORDER BY node, session_id")
        .bind(tenant)
        .fetch_all(db)
        .await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let data: String = r.get(1);
            Some((r.get(0), serde_json::from_str(&data).ok()?))
        })
        .collect())
}

// ---------------------------------------------------------------- channels, subscriptions, endpoints, events

pub async fn set_fallback(db: &Db, tenant: &str, channel: &str, target: Option<&str>) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO channels (tenant, name, fallback) VALUES (?, ?, ?)
         ON CONFLICT (tenant, name) DO UPDATE SET fallback = excluded.fallback",
    )
    .bind(tenant)
    .bind(channel)
    .bind(target)
    .execute(db)
    .await?;
    Ok(())
}

pub async fn fallback(db: &Db, tenant: &str, channel: &str) -> anyhow::Result<Option<String>> {
    let row = sqlx::query("SELECT fallback FROM channels WHERE tenant = ? AND name = ?")
        .bind(tenant)
        .bind(channel)
        .fetch_optional(db)
        .await?;
    Ok(row.and_then(|r| r.get(0)))
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Subscription {
    pub channel: String,
    pub subject: Option<String>,
    pub target: String,
    /// The session that made it, `<session id>@<node>`, when the plane knew it (sc-9581).
    #[serde(skip)]
    pub session: Option<String>,
    /// An admin made it for its target (`fleetlayer admin subscribe`): it keeps delivering whatever the target's own
    /// grants say. Otherwise the target made it under its own `subscribe` grant, decided again at each delivery
    /// (sc-9905). The newest to subscribe decides.
    #[serde(skip)]
    pub admin_made: bool,
    /// It starts its session when an event comes and the session isn't running (`starts.rs`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<StartWith>,
    /// Only events of these kinds (`github.issues`); empty: every kind (`fleetlayer subscribe --kind`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kinds: Vec<String>,
    /// CI results only when they failed, timed out or didn't start; other kinds of event as they come
    /// (`fleetlayer subscribe --failures`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub failures: bool,
    /// Only events with these GitHub actions (`opened`, `created`); empty: every action. An event without an action,
    /// and a CI result, isn't affected (`fleetlayer subscribe --actions`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<String>,
    /// No event a bot acted on or wrote; CI results still come (`fleetlayer subscribe --skip-bots`).
    #[serde(default, rename = "skipBots", skip_serializing_if = "std::ops::Not::not")]
    pub skip_bots: bool,
    /// A bot's edits of its comments come too (`fleetlayer subscribe --bot-edits`). Without it they don't: a bot that
    /// keeps one comment current (a build's status) would wake every subscriber with nothing to act on (sc-11698).
    #[serde(default, rename = "botEdits", skip_serializing_if = "std::ops::Not::not")]
    pub bot_edits: bool,
    /// No event these GitHub logins acted on or wrote, case ignored; CI results still come
    /// (`fleetlayer subscribe --skip-author`).
    #[serde(default, rename = "skipAuthors", skip_serializing_if = "Vec::is_empty")]
    pub skip_authors: Vec<String>,
    /// A commit subscription hears each result as it comes (`fleetlayer subscribe --each`). Without it, failures come
    /// at once and the rest is gathered into one summary once every run completed (sc-10358).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub each: bool,
}

/// How many kinds, actions or skipped authors a subscription may name, each.
pub const SUBSCRIPTION_KINDS_MAX: usize = 20;

impl Subscription {
    /// Whether this subscription takes `e`, as far as its filters go (its subject is matched elsewhere). A check suite
    /// or check run GitHub Actions reports is never delivered: the workflow runs it's made of already are.
    pub fn wants(&self, e: &fleetlayer_protocol::ext::Event) -> bool {
        if repeats_runs(e) {
            return false;
        }
        let blocked = e.kind == crate::hooks_blocked::BLOCKED;
        // A blocked pull request is a pull request's event to a `--kind github.pull_request` filter.
        if !self.kinds.is_empty()
            && !self.kinds.iter().any(|k| crate::event_kinds::answers(e, k) || (blocked && k == "github.pull_request"))
        {
            return false;
        }
        if blocked {
            // Like a failed run: it won't merge by itself, whoever dropped it (the queue's bot) and whatever --actions say.
            return true;
        }
        let ci = ci_result(e);
        if (self.failures || self.gathers()) && ci.is_some_and(|failed| !failed) {
            return false;
        }
        if ci.is_some() {
            // CI results go by --failures alone: a run's action is its progress, and a bot's push still breaks main.
            return true;
        }
        let s = |k: &str| e.body.get(k).and_then(serde_json::Value::as_str);
        if !self.actions.is_empty() && s("action").is_some_and(|a| !self.actions.iter().any(|x| x == a)) {
            return false;
        }
        if self.skip_bots && e.body.get("bot").and_then(serde_json::Value::as_bool) == Some(true) {
            return false;
        }
        if !self.bot_edits && crate::hooks::bot_edit(e) {
            return false;
        }
        let by = [s("author"), s("sender")];
        !self.skip_authors.iter().any(|skip| by.iter().flatten().any(|who| who.eq_ignore_ascii_case(skip)))
    }

    /// A commit subscription that gathers its results into one summary: a CI result that didn't fail isn't delivered on
    /// its own (sc-10358).
    pub fn gathers(&self) -> bool {
        !self.each && self.subject.as_deref().and_then(crate::hooks::commit_subject).is_some()
    }

    /// Only the filters of a subscription row (its channel and target left empty; its subject, where the row has it,
    /// since a commit's decides whether it gathers).
    fn filters_of(r: &sqlx::sqlite::SqliteRow) -> Subscription {
        Subscription {
            subject: r.try_get("subject").ok().flatten(),
            each: r.try_get("each_result").unwrap_or(false),
            kinds: list_of(r, "kinds"),
            failures: r.get("failures"),
            actions: list_of(r, "actions"),
            skip_bots: r.get("skip_bots"),
            bot_edits: r.try_get("bot_edits").unwrap_or(false),
            skip_authors: list_of(r, "skip_authors"),
            ..Default::default()
        }
    }

    /// This subscription with `r`'s filters.
    fn with_filters(self, r: &sqlx::sqlite::SqliteRow) -> Subscription {
        let f = Subscription::filters_of(r);
        Subscription {
            kinds: f.kinds,
            failures: f.failures,
            actions: f.actions,
            skip_bots: f.skip_bots,
            bot_edits: f.bot_edits,
            skip_authors: f.skip_authors,
            each: f.each,
            ..self
        }
    }
}

/// A check suite or check run that GitHub Actions reports: the workflow runs of the same commit say the same thing,
/// one message per workflow, so a subscriber would hear each result twice.
pub fn repeats_runs(e: &fleetlayer_protocol::ext::Event) -> bool {
    matches!(e.kind.as_str(), "github.check_suite" | "github.check_run")
        && e.body.get("app").and_then(serde_json::Value::as_str) == Some("github-actions")
}

/// Whether `e` is a CI result, and if so whether it failed, timed out or didn't start: a GitHub workflow run, check
/// suite or check run, a commit status, or CircleCI's. A run still going (`requested`, `in_progress`) is a result that
/// hasn't failed. None for every other kind of event.
pub fn ci_result(e: &fleetlayer_protocol::ext::Event) -> Option<bool> {
    let s = |k: &str| e.body.get(k).and_then(serde_json::Value::as_str);
    match e.kind.as_str() {
        "github.workflow_run" | "github.check_suite" | "github.check_run" => {
            Some(s("conclusion").is_some_and(|c| crate::hooks::FAILED_RUN.contains(&c)))
        }
        "github.status" => Some(matches!(s("state"), Some("failure" | "error"))),
        k if k.starts_with("circleci.") => {
            Some(s("status").is_some_and(|st| crate::readers::CIRCLECI_FAILURES.contains(&st)))
        }
        _ => None,
    }
}

/// How a subscription starts its session, and its record of doing so.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartWith {
    /// The folder for a fresh start, and the only folder a resumed session may have worked in. None: resume the tab's
    /// newest session wherever it worked, and never start fresh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// `claude` (the default) or `codex`, for a fresh start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    /// Filled in when listed, never taken from a request.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub starts: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_start_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_start_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_start_error_at: Option<i64>,
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

/// Subscribe, or change how an existing subscription starts its session. A subscription with no subject is a single
/// row too (SQLite's UNIQUE lets two NULLs past, so it's looked up first).
pub async fn subscribe(db: &Db, tenant: &str, s: &Subscription) -> anyhow::Result<()> {
    let (start, cwd, harness) = match &s.start {
        Some(w) => (true, w.cwd.as_deref(), w.harness.as_deref()),
        None => (false, None, None),
    };
    let kinds = serde_json::to_string(&s.kinds)?;
    let actions = serde_json::to_string(&s.actions)?;
    let skip_authors = serde_json::to_string(&s.skip_authors)?;
    // Subscribing again was decided just now: a stop recorded before is over, and isn't said as resumed (sc-10305).
    sqlx::query("DELETE FROM subscription_lapses WHERE tenant = ? AND channel = ? AND target = ?")
        .bind(tenant)
        .bind(&s.channel)
        .bind(&s.target)
        .execute(db)
        .await?;
    // The session subscribing, by its ID: the newest to subscribe the target holds it.
    let session = session_subject(db, tenant, &s.target).await;
    let updated = sqlx::query(
        "UPDATE subscriptions SET start = ?, start_cwd = ?, start_harness = ?, kinds = ?, failures = ?, actions = ?,
         skip_bots = ?, skip_authors = ?, session = COALESCE(?, session), admin_made = ?, each_result = ?,
         summarized = 0, bot_edits = ?
         WHERE tenant = ? AND channel = ? AND subject IS ? AND target = ?",
    )
    .bind(start)
    .bind(cwd)
    .bind(harness)
    .bind(&kinds)
    .bind(s.failures)
    .bind(&actions)
    .bind(s.skip_bots)
    .bind(&skip_authors)
    .bind(&session)
    .bind(s.admin_made)
    .bind(s.each)
    .bind(s.bot_edits)
    .bind(tenant)
    .bind(&s.channel)
    .bind(&s.subject)
    .bind(&s.target)
    .execute(db)
    .await?;
    if updated.rows_affected() > 0 {
        return crate::unheard::heard(db, tenant, &s.channel, s.subject.as_deref()).await;
    }
    sqlx::query(
        "INSERT OR IGNORE INTO subscriptions (tenant, channel, subject, target, created_at, start, start_cwd,
         start_harness, kinds, failures, actions, skip_bots, skip_authors, session, admin_made, each_result, bot_edits)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(tenant)
    .bind(&s.channel)
    .bind(&s.subject)
    .bind(&s.target)
    .bind(now_ms())
    .bind(start)
    .bind(cwd)
    .bind(harness)
    .bind(&kinds)
    .bind(s.failures)
    .bind(&actions)
    .bind(s.skip_bots)
    .bind(&skip_authors)
    .bind(&session)
    .bind(s.admin_made)
    .bind(s.each)
    .bind(s.bot_edits)
    .execute(db)
    .await?;
    crate::unheard::heard(db, tenant, &s.channel, s.subject.as_deref()).await
}

/// A subscription that starts its session, from its row.
fn start_with(r: &sqlx::sqlite::SqliteRow) -> Option<StartWith> {
    let on: bool = r.get("start");
    on.then(|| StartWith {
        cwd: r.get("start_cwd"),
        harness: r.get("start_harness"),
        starts: r.get("starts"),
        last_start_at: r.get("last_start_at"),
        last_start_error: r.get("last_start_error"),
        last_start_error_at: r.get("last_start_error_at"),
    })
}

/// The subscriptions of `target` on `channel` matching `subjects` (or the whole channel) that start their session:
/// `(row id, how)`, the oldest first.
pub async fn start_subscriptions(
    db: &Db,
    tenant: &str,
    channel: &str,
    subjects: &[&str],
    target: &str,
) -> anyhow::Result<Vec<(i64, StartWith)>> {
    let rows = sqlx::query(
        "SELECT id, subject, start, start_cwd, start_harness, starts, last_start_at, last_start_error,
         last_start_error_at FROM subscriptions WHERE tenant = ? AND channel = ? AND target = ? AND start = 1
         ORDER BY id",
    )
    .bind(tenant)
    .bind(channel)
    .bind(target)
    .fetch_all(db)
    .await?;
    Ok(rows
        .iter()
        .filter(|r| r.get::<Option<String>, _>("subject").is_none_or(|s| subjects.contains(&s.as_str())))
        .filter_map(|r| Some((r.get("id"), start_with(r)?)))
        .collect())
}

/// Every subscription of `target` that starts it: for the note a close gives.
pub async fn starting(db: &Db, tenant: &str, target: &str) -> anyhow::Result<Vec<Subscription>> {
    Ok(subscriptions(db, tenant).await?.into_iter().filter(|s| s.target == target && s.start.is_some()).collect())
}

/// Take a start of `target` for subscription `id`, carrying event `event_id`: true when none of the target's start
/// subscriptions started it within `every_ms` or is making a start now, so this one is queued. One statement, so two
/// events at once, or two subscriptions of one session, never both start it.
pub async fn claim_start(
    db: &Db,
    tenant: &str,
    id: i64,
    target: &str,
    event_id: i64,
    every_ms: i64,
) -> anyhow::Result<bool> {
    let now = now_ms();
    let r = sqlx::query(
        "UPDATE subscriptions SET last_start_at = ?, starts = starts + 1, start_state = 'queued', start_event_id = ?,
         start_approval = NULL, start_waiting_since = NULL
         WHERE id = ? AND start = 1 AND NOT EXISTS (
             SELECT 1 FROM subscriptions o WHERE o.tenant = ? AND o.target = ? AND o.start = 1
             AND (o.start_state IS NOT NULL OR (o.last_start_at IS NOT NULL AND o.last_start_at > ?)))",
    )
    .bind(now)
    .bind(event_id)
    .bind(id)
    .bind(tenant)
    .bind(target)
    .bind(now - every_ms)
    .execute(db)
    .await?;
    Ok(r.rows_affected() > 0)
}

/// A start in the making for one of `target`'s subscriptions: `(subscription id, state)`, and the newest event made its
/// first prompt, so the one that starts it, once approved, is the latest.
pub async fn start_in_making(
    db: &Db,
    tenant: &str,
    target: &str,
    event_id: i64,
) -> anyhow::Result<Option<(i64, String)>> {
    let row = sqlx::query(
        "SELECT id, start_state FROM subscriptions WHERE tenant = ? AND target = ? AND start = 1
         AND start_state IS NOT NULL LIMIT 1",
    )
    .bind(tenant)
    .bind(target)
    .fetch_optional(db)
    .await?;
    let Some(r) = row else { return Ok(None) };
    let id: i64 = r.get(0);
    sqlx::query("UPDATE subscriptions SET start_event_id = MAX(COALESCE(start_event_id, 0), ?) WHERE id = ?")
        .bind(event_id)
        .bind(id)
        .execute(db)
        .await?;
    Ok(Some((id, r.get(1))))
}

/// A start in the making, as its row holds it.
#[derive(Debug, Clone)]
pub struct PendingStart {
    pub id: i64,
    pub tenant: String,
    pub sub: Subscription,
    pub state: String,
    pub event_id: Option<i64>,
    pub approval: Option<String>,
    pub waiting_since: Option<i64>,
}

const PENDING_COLUMNS: &str = "id, tenant, channel, subject, target, start, start_cwd, start_harness, starts, \
    last_start_at, last_start_error, last_start_error_at, start_state, start_event_id, start_approval, \
    start_waiting_since";

fn pending_row(r: &sqlx::sqlite::SqliteRow) -> PendingStart {
    PendingStart {
        id: r.get("id"),
        tenant: r.get("tenant"),
        sub: Subscription {
            channel: r.get("channel"),
            subject: r.get("subject"),
            target: r.get("target"),
            start: start_with(r),
            ..Default::default()
        },
        state: r.get("start_state"),
        event_id: r.get("start_event_id"),
        approval: r.get("start_approval"),
        waiting_since: r.get("start_waiting_since"),
    }
}

/// Subscription `id`'s start in the making, if it has one.
pub async fn pending_start(db: &Db, id: i64) -> anyhow::Result<Option<PendingStart>> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {PENDING_COLUMNS} FROM subscriptions WHERE id = ? AND start = 1 AND start_state IS NOT NULL"
    )))
    .bind(id)
    .fetch_optional(db)
    .await?;
    Ok(row.as_ref().map(pending_row))
}

/// Starts to make now, every tenant: those queued (all of them when `all_queued`, after a restart; else those queued
/// over a minute ago, which a failure on the way left behind), and those waiting whose approval request was decided,
/// or that have waited `give_up_ms`.
pub async fn starts_due(db: &Db, all_queued: bool, give_up_ms: i64) -> anyhow::Result<Vec<PendingStart>> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {PENDING_COLUMNS} FROM subscriptions s WHERE start = 1 AND (
             (start_state = 'queued' AND (? OR last_start_at <= ?))
             OR (start_state = 'waiting' AND (start_waiting_since <= ? OR EXISTS (
                 SELECT 1 FROM approvals a WHERE a.tenant = s.tenant AND a.id = s.start_approval
                 AND a.status != 'pending'))))"
    )))
    .bind(all_queued)
    .bind(now_ms() - 60_000)
    .bind(now_ms() - give_up_ms)
    .fetch_all(db)
    .await?;
    Ok(rows.iter().map(pending_row).collect())
}

/// Subscription `id`'s start waits for the person to approve request `approval`.
pub async fn start_waits(db: &Db, id: i64, approval: Option<&str>) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE subscriptions SET start_state = 'waiting', start_approval = ?,
         start_waiting_since = COALESCE(start_waiting_since, ?) WHERE id = ?",
    )
    .bind(approval)
    .bind(now_ms())
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

/// How subscription `id`'s start went: an error is kept with its time; a success clears the last one. Either way the
/// start in the making is done.
pub async fn start_ended(db: &Db, id: i64, error: Option<&str>) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE subscriptions SET last_start_error = ?, last_start_error_at = ?, start_state = NULL,
         start_event_id = NULL, start_approval = NULL, start_waiting_since = NULL WHERE id = ?",
    )
    .bind(error.map(|e| e.chars().take(1000).collect::<String>()))
    .bind(error.map(|_| now_ms()))
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

/// Subscriptions whose last start failed since `since`, every tenant: `(tenant, subscription)`.
pub async fn failed_starts(db: &Db, since: i64) -> anyhow::Result<Vec<(String, Subscription)>> {
    let rows = sqlx::query(
        "SELECT tenant, channel, subject, target, start, start_cwd, start_harness, starts, last_start_at,
         last_start_error, last_start_error_at, kinds, failures, actions, skip_bots, skip_authors, bot_edits FROM subscriptions
         WHERE start = 1 AND last_start_error IS NOT NULL AND last_start_error_at >= ?",
    )
    .bind(since)
    .fetch_all(db)
    .await?;
    Ok(rows
        .iter()
        .map(|r| {
            (
                r.get("tenant"),
                Subscription {
                    channel: r.get("channel"),
                    subject: r.get("subject"),
                    target: r.get("target"),
                    start: start_with(r),
                    ..Default::default()
                }
                .with_filters(r),
            )
        })
        .collect())
}

/// Subscription `id` no longer starts its session (its folder is gone, sc-10725): it stays, delivering to the session
/// while it runs, and its last start's error stays as why.
pub async fn stop_starting(db: &Db, id: i64) -> anyhow::Result<()> {
    sqlx::query("UPDATE subscriptions SET start = 0 WHERE id = ?").bind(id).execute(db).await?;
    Ok(())
}

/// Subscriptions that stopped starting their session since `since` ([`stop_starting`]), every tenant:
/// `(tenant, subscription, why)`.
pub async fn stopped_starts(db: &Db, since: i64) -> anyhow::Result<Vec<(String, Subscription, String)>> {
    let rows = sqlx::query(
        "SELECT tenant, channel, subject, target, last_start_error FROM subscriptions
         WHERE start = 0 AND last_start_error IS NOT NULL AND last_start_error_at >= ?",
    )
    .bind(since)
    .fetch_all(db)
    .await?;
    Ok(rows
        .iter()
        .map(|r| {
            let s = Subscription {
                channel: r.get("channel"),
                subject: r.get("subject"),
                target: r.get("target"),
                ..Default::default()
            };
            (r.get("tenant"), s, r.get("last_start_error"))
        })
        .collect())
}

pub async fn unsubscribe(db: &Db, tenant: &str, s: &Subscription) -> anyhow::Result<bool> {
    // Its own subscriptions by its tab, or by the session that made them (a renamed session's). A row made under the
    // session's ID address before the plane knew the session has no `session`: its target is the session (sc-12470).
    let session = session_subject(db, tenant, &s.target).await;
    let n = sqlx::query(
        "DELETE FROM subscriptions WHERE tenant = ? AND channel = ? AND subject IS ?
         AND (target = ? OR COALESCE(session, target) = ?)",
    )
    .bind(tenant)
    .bind(&s.channel)
    .bind(&s.subject)
    .bind(&s.target)
    .bind(&session)
    .execute(db)
    .await?;
    Ok(n.rows_affected() > 0)
}

pub async fn subscriptions(db: &Db, tenant: &str) -> anyhow::Result<Vec<Subscription>> {
    let rows = sqlx::query(
        "SELECT channel, subject, target, session, start, start_cwd, start_harness, starts, last_start_at,
         last_start_error, last_start_error_at, kinds, failures, actions, skip_bots, skip_authors, bot_edits, admin_made,
         each_result FROM subscriptions WHERE tenant = ?
         ORDER BY channel, target",
    )
    .bind(tenant)
    .fetch_all(db)
    .await?;
    Ok(rows
        .iter()
        .map(|r| {
            Subscription {
                channel: r.get("channel"),
                subject: r.get("subject"),
                target: r.get("target"),
                session: r.get("session"),
                start: start_with(r),
                admin_made: r.get("admin_made"),
                ..Default::default()
            }
            .with_filters(r)
        })
        .collect())
}

/// A subscription row's list in `column` (kinds, actions, skip_authors; `[]` when it holds anything else).
fn list_of(r: &sqlx::sqlite::SqliteRow, column: &str) -> Vec<String> {
    serde_json::from_str(&r.get::<String, _>(column)).unwrap_or_default()
}

/// The repository a subject of the form `<owner>/<repo>@<branch or commit>` is about (a CircleCI job's, a GitHub run's,
/// a pull request's), whose subscriptions and watches hear it too: one to `owner/repo` hears every branch and commit
/// of it, while one to `owner/repo@main` hears only `main` (sc-9928). `None` for any other subject.
pub fn repo_of(subject: &str) -> Option<&str> {
    let (repo, rest) = subject.split_once('@')?;
    let (owner, name) = repo.split_once('/')?;
    (!owner.is_empty() && !name.is_empty() && !name.contains('/') && !rest.is_empty()).then_some(repo)
}

/// A subscription or watch subject that names a whole repository (`owner/repo`, no `@`): it hears `owner/repo@…`
/// events as well as its own.
pub fn whole_repo(subject: &str) -> Option<&str> {
    let (owner, name) = subject.split_once('/')?;
    (!owner.is_empty() && !name.is_empty() && !name.contains('/') && !subject.contains('@')).then_some(subject)
}

/// The stem of a subscription or watch subject that ends in `/*` (`visualci/*` gives `visualci/`): it hears every
/// subject that starts with the stem. `None` for any other subject, and for a stem that's only `/` or has another `*`.
pub fn subject_prefix(subject: &str) -> Option<&str> {
    let stem = subject.strip_suffix('*')?;
    (stem.len() > 1 && stem.ends_with('/') && !stem.contains('*')).then_some(stem)
}

/// [`targets`] for every subject in `subjects`.
#[cfg(test)]
pub async fn targets_any(
    db: &Db,
    tenant: &str,
    e: &fleetlayer_protocol::ext::Event,
    subjects: &[&str],
) -> anyhow::Result<Vec<String>> {
    Ok(names(matched_any(db, tenant, e, subjects).await?))
}

/// The targets event `e` goes to as about `subject`, each once, before grants are decided again (`route::still_granted`).
#[cfg(test)]
pub async fn targets(
    db: &Db,
    tenant: &str,
    e: &fleetlayer_protocol::ext::Event,
    subject: Option<&str>,
) -> anyhow::Result<Vec<String>> {
    Ok(names(matched(db, tenant, e, subject).await?))
}

/// One subscription an event matched.
#[derive(Debug, Clone, PartialEq)]
pub struct Matched {
    /// Where it goes: the session that subscribed while it runs, under the name it goes by now; otherwise the target.
    pub to: String,
    /// The target that made it under its own `subscribe` grant, decided again before it's delivered (sc-9905); None
    /// for one an admin made.
    pub own_grant_of: Option<String>,
}

#[cfg(test)]
fn names(m: Vec<Matched>) -> Vec<String> {
    let mut out: Vec<String> = m.into_iter().map(|m| m.to).collect();
    out.sort();
    out.dedup();
    out
}

/// [`matched`] for every subject in `subjects` (a GitHub workflow run matches its branch and its commit).
pub async fn matched_any(
    db: &Db,
    tenant: &str,
    e: &fleetlayer_protocol::ext::Event,
    subjects: &[&str],
) -> anyhow::Result<Vec<Matched>> {
    let mut out = matched(db, tenant, e, subjects.first().copied()).await?;
    for s in subjects.iter().skip(1) {
        out.extend(matched(db, tenant, e, Some(s)).await?);
    }
    Ok(out)
}

/// The subscriptions event `e` matches as about `subject`, as [`targets`] decides them, with how each was granted.
pub async fn matched(
    db: &Db,
    tenant: &str,
    e: &fleetlayer_protocol::ext::Event,
    subject: Option<&str>,
) -> anyhow::Result<Vec<Matched>> {
    let rows = sqlx::query(
        "SELECT target, session, subject, kinds, failures, actions, skip_bots, skip_authors, bot_edits, admin_made, each_result
         FROM subscriptions
         WHERE tenant = ? AND channel = ? AND (subject IS NULL OR subject = ? OR subject = ?
           OR (? IS NOT NULL AND subject LIKE '%/*'
               AND substr(?, 1, length(subject) - 1) = substr(subject, 1, length(subject) - 1)))
         ORDER BY target",
    )
    .bind(tenant)
    .bind(&e.channel)
    .bind(subject)
    .bind(subject.and_then(repo_of))
    // A subscription to `prefix/*` hears every subject that starts with `prefix/`.
    .bind(subject)
    .bind(subject)
    .fetch_all(db)
    .await?;
    let mut out = vec![];
    for r in rows.iter().filter(|r| Subscription::filters_of(r).wants(e)) {
        let target: String = r.get("target");
        // A target that is a session's ID address is that session, whether or not the plane knew it then (sc-12470):
        // it hears under the name it goes by now. A tab address names no session ID, so it stays as it is.
        let session = r.get::<Option<String>, _>("session").unwrap_or_else(|| target.clone());
        let running = running_name(db, tenant, &session).await;
        let admin_made: bool = r.get("admin_made");
        out.push(Matched {
            to: running.unwrap_or_else(|| target.clone()),
            own_grant_of: (!admin_made).then_some(target),
        });
    }
    Ok(out)
}

#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Endpoint {
    pub id: String,
    pub label: String,
    pub channel: String,
    pub created_at: i64,
    pub event_count: i64,
    pub last_event_at: Option<i64>,
    /// The secret the sender signs deliveries with (GitHub, Sentry, CircleCI); never shown.
    #[serde(skip)]
    pub signing_secret: Option<String>,
    /// Whether it has one, for listings.
    pub signed: bool,
    /// Deliver every action of a workflow run, not only `completed`, and CircleCI's successes.
    pub all_actions: bool,
    /// Its reader, filters, templates and parser.
    pub config: crate::endpoint_config::EndpointConfig,
    /// The node whose agents may change its settings (with `write` on `endpoint:<label>`); None: only the person.
    pub owner: Option<String>,
    /// Its parser's record, while it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parser_stats: Option<ParserStats>,
}

/// What an endpoint's parser has done since it was attached.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParserStats {
    pub runs: i64,
    /// Deliveries it printed nothing for.
    pub drops: i64,
    /// Deliveries it failed on, which the generic reader read instead.
    pub errors: i64,
    pub last_error: Option<String>,
    pub last_error_at: Option<i64>,
    /// When it last printed an event.
    pub last_kept_at: Option<i64>,
    pub since: Option<i64>,
}

fn endpoint_config(raw: Option<String>) -> crate::endpoint_config::EndpointConfig {
    raw.and_then(|r| serde_json::from_str(&r).ok()).unwrap_or_default()
}

/// A constant: nothing from a request is ever formatted into these queries.
const ENDPOINT_COLUMNS: &str = "id, label, channel, created_at, event_count, last_event_at, signing_secret, \
    all_actions, config, owner, parser_runs, parser_drops, parser_errors, parser_last_error, parser_last_error_at, \
    parser_last_kept_at, parser_since";

fn endpoint_row(r: &sqlx::sqlite::SqliteRow) -> Endpoint {
    let config = endpoint_config(r.get("config"));
    let signing_secret: Option<String> = r.get("signing_secret");
    let parser_stats = config.parser.is_some().then(|| ParserStats {
        runs: r.get("parser_runs"),
        drops: r.get("parser_drops"),
        errors: r.get("parser_errors"),
        last_error: r.get("parser_last_error"),
        last_error_at: r.get("parser_last_error_at"),
        last_kept_at: r.get("parser_last_kept_at"),
        since: r.get("parser_since"),
    });
    Endpoint {
        id: r.get("id"),
        label: r.get("label"),
        channel: r.get("channel"),
        created_at: r.get("created_at"),
        event_count: r.get("event_count"),
        last_event_at: r.get("last_event_at"),
        signed: signing_secret.is_some(),
        signing_secret,
        all_actions: r.get("all_actions"),
        config,
        owner: r.get("owner"),
        parser_stats,
    }
}

/// Add a webhook endpoint: returns it and its secret, shown once. Labels are unique in a tenant: the access policy
/// grants by label (`endpoint:<label>`).
pub async fn add_endpoint(
    db: &Db,
    tenant: &str,
    label: &str,
    channel: &str,
    signing_secret: Option<&str>,
    all_actions: bool,
) -> anyhow::Result<(Endpoint, String)> {
    if let Err(e) = crate::route::outside_publish_allowed(channel) {
        anyhow::bail!("{}", e.message);
    }
    anyhow::ensure!(
        !label.is_empty() && label.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')),
        "an endpoint's label is letters, digits, '-', '_' and '.': {label:?}"
    );
    anyhow::ensure!(
        !endpoints(db, tenant).await?.iter().any(|e| e.label.eq_ignore_ascii_case(label)),
        "an endpoint is already labelled {label}: labels name endpoints in the access policy, so each is unique"
    );
    let (id, secret) = (new_id(), new_secret());
    let now = now_ms();
    sqlx::query(
        "INSERT INTO endpoints (tenant, id, secret_hash, label, channel, created_at, signing_secret, all_actions)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(tenant)
    .bind(&id)
    .bind(hash(&secret))
    .bind(label)
    .bind(channel)
    .bind(now)
    .bind(signing_secret)
    .bind(all_actions)
    .execute(db)
    .await?;
    let e = Endpoint {
        id,
        label: label.into(),
        channel: channel.into(),
        created_at: now,
        signing_secret: signing_secret.map(str::to_string),
        signed: signing_secret.is_some(),
        all_actions,
        ..Default::default()
    };
    Ok((e, secret))
}

pub async fn endpoints(db: &Db, tenant: &str) -> anyhow::Result<Vec<Endpoint>> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {ENDPOINT_COLUMNS} FROM endpoints WHERE tenant = ? ORDER BY label"
    )))
    .bind(tenant)
    .fetch_all(db)
    .await?;
    Ok(rows.iter().map(endpoint_row).collect())
}

/// Every tenant's endpoints that have a parser, with their tenant: for `/healthz`.
pub async fn parser_endpoints(db: &Db) -> anyhow::Result<Vec<(String, Endpoint)>> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT tenant, {ENDPOINT_COLUMNS} FROM endpoints WHERE parser_since IS NOT NULL"
    )))
    .fetch_all(db)
    .await?;
    Ok(rows.iter().map(|r| (r.get("tenant"), endpoint_row(r))).filter(|(_, e)| e.config.parser.is_some()).collect())
}

/// The endpoint an incoming webhook names, if its secret matches: (tenant, endpoint).
pub async fn endpoint_for(db: &Db, id: &str, secret: &str) -> anyhow::Result<Option<(String, Endpoint)>> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT tenant, secret_hash, {ENDPOINT_COLUMNS} FROM endpoints WHERE id = ?"
    )))
    .bind(id)
    .fetch_optional(db)
    .await?;
    let Some(r) = row else { return Ok(None) };
    let stored: String = r.get("secret_hash");
    let given = hash(secret);
    if !bool::from(subtle::ConstantTimeEq::ct_eq(stored.as_bytes(), given.as_bytes())) {
        return Ok(None);
    }
    Ok(Some((r.get("tenant"), endpoint_row(&r))))
}

/// Remove an endpoint and its secrets: its URL stops working (404). The events it brought in stay, with their
/// deliveries. False when there's no such endpoint.
pub async fn remove_endpoint(db: &Db, tenant: &str, id: &str) -> anyhow::Result<bool> {
    let r = sqlx::query("DELETE FROM endpoints WHERE tenant = ? AND id = ?").bind(tenant).bind(id).execute(db).await?;
    Ok(r.rows_affected() > 0)
}

/// Give an endpoint a new path secret, returned once; the old URL stops working at once. Its ID, label, channel,
/// signing secret and settings stay. None when there's no such endpoint.
pub async fn rotate_endpoint(db: &Db, tenant: &str, id: &str) -> anyhow::Result<Option<String>> {
    let secret = new_secret();
    let r = sqlx::query("UPDATE endpoints SET secret_hash = ? WHERE tenant = ? AND id = ?")
        .bind(hash(&secret))
        .bind(tenant)
        .bind(id)
        .execute(db)
        .await?;
    Ok((r.rows_affected() > 0).then_some(secret))
}

/// The endpoint `name` names in a tenant: its ID, or its label when exactly one endpoint has it.
pub async fn find_endpoint(db: &Db, tenant: &str, name: &str) -> anyhow::Result<Endpoint> {
    let all = endpoints(db, tenant).await?;
    if let Some(e) = all.iter().find(|e| e.id == name) {
        return Ok(e.clone());
    }
    let mut by_label = all.into_iter().filter(|e| e.label == name);
    match (by_label.next(), by_label.next()) {
        (Some(e), None) => Ok(e),
        (Some(_), Some(_)) => anyhow::bail!("more than one endpoint is labelled {name}: name it by its ID"),
        _ => anyhow::bail!("no endpoint {name} (endpoint list)"),
    }
}

/// Store an endpoint's settings. False when there's no such endpoint.
pub async fn set_endpoint_config(
    db: &Db,
    tenant: &str,
    id: &str,
    c: &crate::endpoint_config::EndpointConfig,
) -> anyhow::Result<bool> {
    let raw = (!c.is_empty()).then(|| serde_json::to_string(c)).transpose()?;
    // A parser attached (or moved to another node) starts a fresh record; one removed clears it.
    let before = sqlx::query("SELECT config FROM endpoints WHERE tenant = ? AND id = ?")
        .bind(tenant)
        .bind(id)
        .fetch_optional(db)
        .await?;
    let Some(before) = before else { return Ok(false) };
    let was = endpoint_config(before.get(0)).parser;
    if was == c.parser {
        sqlx::query("UPDATE endpoints SET config = ? WHERE tenant = ? AND id = ?")
            .bind(raw)
            .bind(tenant)
            .bind(id)
            .execute(db)
            .await?;
    } else {
        sqlx::query(
            "UPDATE endpoints SET config = ?, parser_runs = 0, parser_drops = 0, parser_errors = 0,
             parser_last_error = NULL, parser_last_error_at = NULL, parser_last_kept_at = NULL, parser_since = ?
             WHERE tenant = ? AND id = ?",
        )
        .bind(raw)
        .bind(c.parser.is_some().then(now_ms))
        .bind(tenant)
        .bind(id)
        .execute(db)
        .await?;
    }
    Ok(true)
}

/// Set or clear the node whose agents may change an endpoint's settings. A parser on another node is taken off: it
/// was the old owner's to attach, and its node would go on reading every delivery. False when there's no such
/// endpoint.
pub async fn set_endpoint_owner(db: &Db, tenant: &str, id: &str, owner: Option<&str>) -> anyhow::Result<bool> {
    let Ok(e) = find_endpoint(db, tenant, id).await else { return Ok(false) };
    if let Some(p) = &e.config.parser
        && owner != Some(p.node.as_str())
    {
        let config = crate::endpoint_config::EndpointConfig { parser: None, ..e.config.clone() };
        set_endpoint_config(db, tenant, id, &config).await?;
        tracing::info!(endpoint = %e.label, node = %p.node, "the endpoint changed owner, so its parser was taken off");
    }
    let r = sqlx::query("UPDATE endpoints SET owner = ? WHERE tenant = ? AND id = ?")
        .bind(owner)
        .bind(tenant)
        .bind(id)
        .execute(db)
        .await?;
    Ok(r.rows_affected() > 0)
}

/// What a parser did with one delivery: printed `Some(n)` events, or failed with an error.
pub async fn parser_ran(db: &Db, id: &str, outcome: Result<usize, &str>) -> anyhow::Result<()> {
    let now = now_ms();
    let q = match outcome {
        Ok(0) => sqlx::query("UPDATE endpoints SET parser_runs = parser_runs + 1, parser_drops = parser_drops + 1 WHERE id = ?")
            .bind(id),
        Ok(_) => sqlx::query("UPDATE endpoints SET parser_runs = parser_runs + 1, parser_last_kept_at = ? WHERE id = ?")
            .bind(now)
            .bind(id),
        Err(e) => sqlx::query(
            "UPDATE endpoints SET parser_runs = parser_runs + 1, parser_errors = parser_errors + 1, parser_last_error = ?,
             parser_last_error_at = ? WHERE id = ?",
        )
        .bind(e.chars().take(1000).collect::<String>())
        .bind(now)
        .bind(id),
    };
    q.execute(db).await?;
    Ok(())
}

/// Set or clear an endpoint's signing secret. False when there's no such endpoint.
pub async fn set_signing_secret(db: &Db, tenant: &str, id: &str, secret: Option<&str>) -> anyhow::Result<bool> {
    let r = sqlx::query("UPDATE endpoints SET signing_secret = ? WHERE tenant = ? AND id = ?")
        .bind(secret)
        .bind(tenant)
        .bind(id)
        .execute(db)
        .await?;
    Ok(r.rows_affected() > 0)
}

// ---------------------------------------------------------------- workflow runs per commit

// A commit's runs and the subscriptions waiting on them are in commits.rs.

/// A pull request's branch, from one of its events.
pub async fn record_pr_branch(db: &Db, tenant: &str, repo: &str, number: i64, branch: &str) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO pr_branches (tenant, repo, number, branch, updated_at) VALUES (?, ?, ?, ?, ?)
         ON CONFLICT (tenant, repo, number) DO UPDATE SET branch = excluded.branch, updated_at = excluded.updated_at",
    )
    .bind(tenant)
    .bind(repo)
    .bind(number)
    .bind(branch)
    .bind(now_ms())
    .execute(db)
    .await?;
    sqlx::query("DELETE FROM pr_branches WHERE updated_at < ?")
        .bind(now_ms() - 30 * 24 * 3600 * 1000)
        .execute(db)
        .await?;
    Ok(())
}

/// The branch of a pull request seen before, if any.
pub async fn pr_branch(db: &Db, tenant: &str, repo: &str, number: i64) -> anyhow::Result<Option<String>> {
    Ok(sqlx::query_scalar("SELECT branch FROM pr_branches WHERE tenant = ? AND repo = ? AND number = ?")
        .bind(tenant)
        .bind(repo)
        .bind(number)
        .fetch_optional(db)
        .await?)
}

/// A commit subscription ended with no run of `repo@sha` seen at all: one more miss, unless it's the same commit.
pub async fn note_delivery_miss(db: &Db, tenant: &str, channel: &str, repo: &str, sha: &str) -> anyhow::Result<()> {
    let now = now_ms();
    sqlx::query(
        "INSERT INTO ci_delivery_gaps (tenant, channel, repo, misses, last_sha, first_miss_at, last_miss_at)
         VALUES (?, ?, ?, 1, ?, ?, ?)
         ON CONFLICT (tenant, channel, repo) DO UPDATE SET misses = misses + 1, last_sha = excluded.last_sha,
           last_miss_at = excluded.last_miss_at
         WHERE ci_delivery_gaps.last_sha != excluded.last_sha",
    )
    .bind(tenant)
    .bind(channel)
    .bind(repo)
    .bind(sha)
    .bind(now)
    .bind(now)
    .execute(db)
    .await?;
    Ok(())
}

/// [`had_ci_result`]'s query: tenant, channel, since, repo, repo. The kinds are named, not `LIKE 'circleci.%'`, so
/// it reads only those kinds' events since then, from `events_kind_at`.
pub(crate) const CI_RESULT_SINCE: &str = "SELECT 1 FROM events WHERE tenant = ? AND channel = ? AND at >= ?
   AND kind IN ('github.workflow_run', 'circleci.workflow-completed', 'circleci.job-completed')
   AND (json_extract(body, '$.repository') = ? OR json_extract(body, '$.project') = ?) LIMIT 1";

/// Whether a CI result of `repo` (a GitHub workflow run, CircleCI's) came on `channel` since `since` (ms).
pub async fn had_ci_result(db: &Db, tenant: &str, channel: &str, repo: &str, since: i64) -> anyhow::Result<bool> {
    let found: Option<i64> = sqlx::query_scalar(CI_RESULT_SINCE)
        .bind(tenant)
        .bind(channel)
        .bind(since)
        .bind(repo)
        .bind(repo)
        .fetch_optional(db)
        .await?;
    Ok(found.is_some())
}

/// A repository's webhook delivered something: its deliveries work.
pub async fn clear_delivery_misses(db: &Db, tenant: &str, channel: &str, repo: &str) -> anyhow::Result<()> {
    sqlx::query("DELETE FROM ci_delivery_gaps WHERE tenant = ? AND channel = ? AND repo = ?")
        .bind(tenant)
        .bind(channel)
        .bind(repo)
        .execute(db)
        .await?;
    Ok(())
}

/// The tenants with a delivery gap recorded for `repo` on `channel`.
pub async fn delivery_gap_tenants(db: &Db, channel: &str, repo: &str) -> anyhow::Result<Vec<String>> {
    Ok(sqlx::query_scalar("SELECT tenant FROM ci_delivery_gaps WHERE channel = ? AND repo = ?")
        .bind(channel)
        .bind(repo)
        .fetch_all(db)
        .await?)
}

/// Repositories with misses since `since` (ms): (channel, repo, misses, last sha, last miss at).
pub async fn delivery_gaps(db: &Db, since: i64) -> anyhow::Result<Vec<(String, String, i64, String, i64)>> {
    let rows = sqlx::query(
        "SELECT channel, repo, misses, last_sha, last_miss_at FROM ci_delivery_gaps WHERE last_miss_at >= ?
         ORDER BY channel, repo",
    )
    .bind(since)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|r| (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4))).collect())
}

/// Every commit subscription to `subject` on `channel` ends at `at` (ms), sooner or later than it would have.
pub async fn set_commit_deadlines(db: &Db, tenant: &str, channel: &str, subject: &str, at: i64) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE subscriptions SET expires_at = ? WHERE tenant = ? AND channel = ? AND subject = ? AND expires_at IS NOT NULL",
    )
    .bind(at)
    .bind(tenant)
    .bind(channel)
    .bind(subject)
    .execute(db)
    .await?;
    Ok(())
}

/// A stored event and its source.
pub async fn event(db: &Db, id: i64) -> anyhow::Result<Option<(fleetlayer_protocol::ext::Event, String)>> {
    let row =
        sqlx::query("SELECT channel, kind, subject, summary, body, source, dedupe_key, at FROM events WHERE id = ?")
            .bind(id)
            .fetch_optional(db)
            .await?;
    Ok(row.map(|r| {
        let body: String = r.get(4);
        let e = fleetlayer_protocol::ext::Event {
            channel: r.get(0),
            kind: r.get(1),
            subject: r.get(2),
            summary: r.get(3),
            body: serde_json::from_str(&body).unwrap_or(serde_json::Value::String(body)),
            dedupe_key: r.get(6),
            at: jiff::Timestamp::from_millisecond(r.get(7)).unwrap_or_else(|_| jiff::Timestamp::now()),
        };
        (e, r.get(5))
    }))
}

pub async fn endpoint_hit(db: &Db, id: &str) -> anyhow::Result<()> {
    sqlx::query("UPDATE endpoints SET event_count = event_count + 1, last_event_at = ? WHERE id = ?")
        .bind(now_ms())
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// Store an event. None when its dedupe key was seen before on that channel.
pub async fn add_event(
    db: &Db,
    tenant: &str,
    e: &fleetlayer_protocol::ext::Event,
    source: &str,
) -> anyhow::Result<Option<i64>> {
    let r = sqlx::query(
        "INSERT OR IGNORE INTO events (tenant, channel, kind, subject, summary, body, source, dedupe_key, at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(tenant)
    .bind(&e.channel)
    .bind(&e.kind)
    .bind(&e.subject)
    .bind(&e.summary)
    .bind(e.body.to_string())
    .bind(source)
    .bind(&e.dedupe_key)
    .bind(e.at.as_millisecond())
    .execute(db)
    .await?;
    Ok((r.rows_affected() > 0).then(|| r.last_insert_rowid()))
}

pub async fn event_delivered(db: &Db, id: i64, deliveries: &serde_json::Value) -> anyhow::Result<()> {
    sqlx::query("UPDATE events SET deliveries = ? WHERE id = ?")
        .bind(deliveries.to_string())
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// How far back `fleetlayer events` looks.
pub const MISSED_KEEP_MS: i64 = 7 * 24 * 3600 * 1000;

/// The events `target` was sent since it last read them (an ID above its mark, within `MISSED_KEEP_MS`), oldest
/// first: only those whose delivery to it failed, or with `all` every one. Each is `{id, channel, kind, subject,
/// summary, body, source, at, delivered, error}`, and the mark moves to the newest shown unless `peek`.
pub async fn missed_events(
    db: &Db,
    tenant: &str,
    target: &str,
    channel: Option<&str>,
    all: bool,
    peek: bool,
    limit: i64,
) -> anyhow::Result<Vec<serde_json::Value>> {
    let mark: i64 = sqlx::query("SELECT last_id FROM event_reads WHERE tenant = ? AND target = ?")
        .bind(tenant)
        .bind(target)
        .fetch_optional(db)
        .await?
        .map_or(0, |r| r.get(0));
    let rows = sqlx::query(
        "SELECT e.id, e.channel, e.kind, e.subject, e.summary, e.body, e.source, e.at,
                json_extract(d.value, '$.ok'), json_extract(d.value, '$.error'), json_extract(d.value, '$.watch')
         FROM events e, json_each(e.deliveries) d
         WHERE e.tenant = ? AND e.id > ? AND e.at > ? AND (? IS NULL OR e.channel = ?)
           -- A plain search for the target's name first: most events never went to it, and parsing their deliveries
           -- is the slow part.
           AND instr(e.deliveries, ?) > 0
           AND json_extract(d.value, '$.target') = ? AND (? OR NOT json_extract(d.value, '$.ok'))
         GROUP BY e.id ORDER BY e.id LIMIT ?",
    )
    .bind(tenant)
    .bind(mark)
    .bind(now_ms() - MISSED_KEEP_MS)
    .bind(channel)
    .bind(channel)
    .bind(serde_json::to_string(target)?)
    .bind(target)
    .bind(all)
    .bind(limit)
    .fetch_all(db)
    .await?;
    let out: Vec<serde_json::Value> = rows
        .iter()
        .map(|r| {
            let body: String = r.get(5);
            serde_json::json!({
                "id": r.get::<i64, _>(0), "channel": r.get::<String, _>(1), "kind": r.get::<String, _>(2),
                "subject": r.get::<Option<String>, _>(3), "summary": r.get::<String, _>(4),
                "body": serde_json::from_str::<serde_json::Value>(&body).unwrap_or(serde_json::Value::String(body)),
                "source": r.get::<String, _>(6),
                "at": jiff::Timestamp::from_millisecond(r.get(7)).ok(),
                "delivered": r.get::<Option<bool>, _>(8).unwrap_or(false),
                "error": r.get::<Option<String>, _>(9),
                "watch": r.get::<Option<String>, _>(10),
            })
        })
        .collect();
    if !peek && let Some(last) = out.last().and_then(|e| e["id"].as_i64()) {
        sqlx::query(
            "INSERT INTO event_reads (tenant, target, last_id) VALUES (?, ?, ?)
             ON CONFLICT (tenant, target) DO UPDATE SET last_id = MAX(last_id, excluded.last_id)",
        )
        .bind(tenant)
        .bind(target)
        .bind(last)
        .execute(db)
        .await?;
    }
    Ok(out)
}

/// Kinds of event kept no longer than `session.status`'s (sc-12069): GitHub's per-check updates, two thirds of
/// production's events, matter only while a run is going; its `workflow_run`, the run's result, keeps the full time.
pub const SHORT_KINDS: [&str; 3] = ["github.check_run", "github.check_suite", "github.status"];

/// Forget events older than `keep_ms`, and those on `short` or of a [`SHORT_KINDS`] kind older than `short_ms`, a few
/// thousand at a time with a
/// pause between, so the first prune after an upgrade (a table that was never pruned) doesn't hold the database for
/// long, nor take the write lock back before others waiting for it get a turn.
pub async fn prune_events(db: &Db, keep_ms: i64, short: &str, short_ms: i64) -> anyhow::Result<u64> {
    let now = now_ms();
    let mut total = 0;
    loop {
        let r = sqlx::query(
            "DELETE FROM events WHERE id IN (SELECT id FROM events WHERE at < ?
             OR ((channel = ? OR kind IN (?, ?, ?)) AND at < ?) LIMIT 5000)",
        )
        .bind(now - keep_ms)
        .bind(short)
        .bind(SHORT_KINDS[0])
        .bind(SHORT_KINDS[1])
        .bind(SHORT_KINDS[2])
        .bind(now - short_ms)
        .execute(db)
        .await?;
        total += r.rows_affected();
        if r.rows_affected() < 5000 {
            return Ok(total);
        }
        // SQLite's busy handler polls with growing sleeps: a loop straight back into the next DELETE would win the
        // lock every time and leave other writers to time out ("database is locked").
        tokio::time::sleep(PRUNE_PAUSE).await;
    }
}

/// The newest event ID in the tenant (0 when there's none): where a feed that starts now begins.
pub async fn latest_event_id(db: &Db, tenant: &str) -> anyhow::Result<i64> {
    Ok(sqlx::query_scalar::<_, Option<i64>>("SELECT MAX(id) FROM events WHERE tenant = ?")
        .bind(tenant)
        .fetch_one(db)
        .await?
        .unwrap_or(0))
}

/// The events after ID `after`, oldest first, on any of `channels` (every channel when empty) and about `subject`
/// when given (for a whole repository, `owner/repo`, every `owner/repo@…` too: [`whole_repo`]): the cursor feed of
/// `GET /v1/events?after=`. Each is `{id, channel, kind, subject, summary, body,
/// source, at}`, `at` in milliseconds.
pub async fn events_after(
    db: &Db,
    tenant: &str,
    after: i64,
    channels: &[String],
    subject: Option<&str>,
    limit: i64,
) -> anyhow::Result<Vec<serde_json::Value>> {
    let channels = serde_json::to_string(channels)?;
    let rows = sqlx::query(
        "SELECT id, channel, kind, subject, summary, body, source, at FROM events
         WHERE tenant = ? AND id > ?
           AND (json_array_length(?) = 0 OR channel IN (SELECT value FROM json_each(?)))
           AND (? IS NULL OR subject = ? OR (? IS NOT NULL AND substr(subject, 1, length(?) + 1) = ? || '@')
             OR (? IS NOT NULL AND substr(subject, 1, length(?)) = ?))
         ORDER BY id LIMIT ?",
    )
    .bind(tenant)
    .bind(after)
    .bind(&channels)
    .bind(&channels)
    .bind(subject)
    .bind(subject)
    .bind(subject.and_then(whole_repo))
    .bind(subject.and_then(whole_repo))
    .bind(subject.and_then(whole_repo))
    // A `prefix/*` subject covers every subject that starts with `prefix/`.
    .bind(subject.and_then(subject_prefix))
    .bind(subject.and_then(subject_prefix))
    .bind(subject.and_then(subject_prefix))
    .bind(limit)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let body: String = r.get(5);
            serde_json::json!({
                "id": r.get::<i64, _>(0), "channel": r.get::<String, _>(1), "kind": r.get::<String, _>(2),
                "subject": r.get::<Option<String>, _>(3), "summary": r.get::<String, _>(4),
                "body": serde_json::from_str::<serde_json::Value>(&body).unwrap_or(serde_json::Value::String(body)),
                "source": r.get::<String, _>(6), "at": r.get::<i64, _>(7),
            })
        })
        .collect())
}

pub async fn recent_events(db: &Db, tenant: &str, limit: i64) -> anyhow::Result<Vec<serde_json::Value>> {
    recent(db, tenant, limit, false).await
}

/// [`recent_events`] with each event's body, for deciding who may see it.
pub async fn recent_events_with_bodies(db: &Db, tenant: &str, limit: i64) -> anyhow::Result<Vec<serde_json::Value>> {
    recent(db, tenant, limit, true).await
}

async fn recent(db: &Db, tenant: &str, limit: i64, bodies: bool) -> anyhow::Result<Vec<serde_json::Value>> {
    // The body only when asked for: a webhook's payload can be large, and the plain list never shows it.
    let rows = sqlx::query(
        "SELECT id, channel, kind, subject, summary, source, at, deliveries, CASE WHEN ? THEN body END FROM events
         WHERE tenant = ? ORDER BY id DESC LIMIT ?",
    )
    .bind(bodies)
    .bind(tenant)
    .bind(limit)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let deliveries: String = r.get(7);
            let mut e = serde_json::json!({
                "id": r.get::<i64, _>(0), "channel": r.get::<String, _>(1), "kind": r.get::<String, _>(2),
                "subject": r.get::<Option<String>, _>(3), "summary": r.get::<String, _>(4),
                "source": r.get::<String, _>(5), "at": r.get::<i64, _>(6),
                "deliveries": serde_json::from_str::<serde_json::Value>(&deliveries).unwrap_or_default(),
            });
            if bodies {
                let body: String = r.get(8);
                e["body"] = serde_json::from_str(&body).unwrap_or(serde_json::Value::String(body));
            }
            e
        })
        .collect())
}

#[cfg(test)]
mod tests {
    /// The newest events of a tenant are read from an index in ID order, not sorted out of all of the tenant's events
    /// (sc-10629: 1-3 s on a production database, holding a pooled connection throughout). The plan is what this
    /// pins: a test database is too small for the sort to be slow.
    #[tokio::test]
    async fn the_newest_events_are_read_in_order_without_sorting_them_all() {
        use sqlx::Row;
        let db = super::open_memory().await.unwrap();
        for sql in [
            "EXPLAIN QUERY PLAN SELECT id FROM events WHERE tenant = 'default' ORDER BY id DESC LIMIT 10",
            "EXPLAIN QUERY PLAN SELECT MAX(id) FROM events WHERE tenant = 'default'",
        ] {
            let plan: Vec<String> =
                sqlx::query(sql).fetch_all(&db).await.unwrap().iter().map(|r| r.get::<String, _>(3)).collect();
            assert!(plan.iter().any(|p| p.contains("events_tenant")), "{sql}: {plan:?}");
            assert!(!plan.iter().any(|p| p.contains("TEMP B-TREE")), "{sql}: {plan:?}");
        }
    }

    /// A commit's stored CI events are read by their kind from `events_kind_at`, only those of the last day, never by
    /// walking every event of the channel and parsing each body: that ran on every CircleCI commit status and took
    /// seconds on a production database, holding the commits lock (the memory alarm of 14 Dec 2026).
    #[tokio::test]
    async fn a_commits_ci_events_are_read_by_kind_from_an_index() {
        use sqlx::Row;
        let db = super::open_memory().await.unwrap();
        for (sql, params) in [
            (super::commits::JOBS_OF_COMMIT, 5),
            (super::commits::STATUSES_OF_COMMIT, 5),
            (super::commits::NEWER_COMMIT, 6),
            (super::CI_RESULT_SINCE, 5),
        ] {
            // The statements are this crate's own constants.
            let mut q = sqlx::query(sqlx::AssertSqlSafe(format!("EXPLAIN QUERY PLAN {sql}")));
            for _ in 0..params {
                q = q.bind("x");
            }
            let plan: Vec<String> = q.fetch_all(&db).await.unwrap().iter().map(|r| r.get::<String, _>(3)).collect();
            let events: Vec<&String> = plan.iter().filter(|p| p.contains("events")).collect();
            assert!(!events.is_empty(), "{sql}: {plan:?}");
            for p in events {
                assert!(p.contains("USING INDEX events_kind_at (tenant=? AND channel=? AND kind=? AND at>?)"), "{p}");
            }
        }
    }

    /// A database a newer build migrated is refused at start, naming its newest migration and what to do, instead of
    /// sqlx's bare error (sc-8627: a rolled-back image crash-looped on it).
    #[tokio::test]
    async fn a_database_from_a_newer_build_is_refused_saying_why() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("control.db");
        let db = open(&path).await.unwrap();
        sqlx::query(
            "INSERT INTO _sqlx_migrations (version, description, installed_on, success, checksum, execution_time)
             VALUES (9999, 'from the future', CURRENT_TIMESTAMP, 1, x'00', 0)",
        )
        .execute(&db)
        .await
        .unwrap();
        db.close().await;
        let e = open(&path).await.err().unwrap().to_string();
        assert!(e.contains("migrated by a newer fleetlayer-control"), "{e}");
        assert!(e.contains("9999 \"from the future\""), "{e}");
        assert!(e.contains("control-pre-<commit>.db"), "{e}");
        // A database of this build's own starts as ever.
        let fresh = dir.path().join("fresh.db");
        open(&fresh).await.unwrap();
        open(&fresh).await.unwrap();
    }

    /// A subscription to `prefix/*` hears every subject that starts with `prefix/` (an Alertmanager endpoint whose
    /// subjects are `namespace/alertname`), and nothing else; catch-up reads and unheard subjects follow it (sc-10020).
    #[tokio::test]
    async fn a_prefix_subscription_hears_every_subject_under_it() {
        assert_eq!(subject_prefix("visualci/*"), Some("visualci/"));
        for s in ["*", "/*", "visualci*", "visualci", "a/*/*", "a*/*"] {
            assert_eq!(subject_prefix(s), None, "{s}");
        }
        let db = open_memory().await.unwrap();
        let t = DEFAULT_TENANT;
        let sub = Subscription {
            channel: "alerts".into(),
            subject: Some("visualci/*".into()),
            target: "visualci@agents".into(),
            ..Default::default()
        };
        subscribe(&db, t, &sub).await.unwrap();
        let event = |subject: &str| fleetlayer_protocol::ext::Event {
            channel: "alerts".into(),
            kind: "alertmanager.alert".into(),
            subject: Some(subject.into()),
            at: jiff::Timestamp::now(),
            dedupe_key: None,
            summary: String::new(),
            body: serde_json::json!({}),
        };
        for subject in ["visualci/VisualCIRendersFailing", "visualci/a/b"] {
            let e = event(subject);
            assert_eq!(targets(&db, t, &e, Some(subject)).await.unwrap(), ["visualci@agents"], "{subject}");
        }
        for subject in ["visualci", "visualcix/Down", "talira/VisualCI", "Visualci/Down"] {
            let e = event(subject);
            assert!(targets(&db, t, &e, Some(subject)).await.unwrap().is_empty(), "{subject}");
        }
        assert!(targets(&db, t, &event("x"), None).await.unwrap().is_empty());
    }

    /// A subscription to a repository hears its CI on every branch and commit; one to a branch hears only that branch
    /// (sc-9928: a repo's CircleCI failures went to the trouble fallback although its coordinator had subscribed).
    #[tokio::test]
    async fn a_repo_subscription_hears_every_branch_and_a_branch_subscription_only_its_own() {
        let db = open_memory().await.unwrap();
        let t = DEFAULT_TENANT;
        let sub = |subject: &str, target: &str| Subscription {
            channel: "ci".into(),
            subject: Some(subject.into()),
            target: target.into(),
            ..Default::default()
        };
        subscribe(&db, t, &sub("acme/api", "coordinator@agents")).await.unwrap();
        subscribe(&db, t, &sub("acme/api@main", "release@agents")).await.unwrap();
        subscribe(&db, t, &sub("acme/web", "web@agents")).await.unwrap();
        let event = |kind: &str, subject: &str| fleetlayer_protocol::ext::Event {
            channel: "ci".into(),
            kind: kind.into(),
            subject: Some(subject.into()),
            at: jiff::Timestamp::now(),
            dedupe_key: None,
            summary: String::new(),
            body: serde_json::json!({}),
        };
        let circleci = event("circleci.job", "acme/api@fix-login");
        assert_eq!(targets(&db, t, &circleci, circleci.subject.as_deref()).await.unwrap(), ["coordinator@agents"]);
        let main = event("circleci.job", "acme/api@main");
        assert_eq!(
            targets(&db, t, &main, main.subject.as_deref()).await.unwrap(),
            ["coordinator@agents", "release@agents"]
        );
        // A GitHub run matches its branch and its commit: each target once.
        let run = event("github.workflow_run", "acme/api@main");
        let got = targets_any(&db, t, &run, &["acme/api@main", "acme/api@0123abcd"]).await.unwrap();
        assert_eq!(got, ["coordinator@agents", "release@agents"]);
        // Neither a repository whose name only starts the same nor a subject that isn't a repository's.
        for subject in ["acme/api-docs@main", "acme/apiary@main", "acme@main", "api@agents"] {
            let e = event("circleci.job", subject);
            assert!(
                !targets(&db, t, &e, Some(subject)).await.unwrap().contains(&"coordinator@agents".to_string()),
                "{subject}"
            );
        }
    }

    #[test]
    fn a_repo_is_read_only_from_a_repos_subject() {
        assert_eq!(repo_of("DocSpring/docspring@main"), Some("DocSpring/docspring"));
        assert_eq!(repo_of("o/r@0123abcd"), Some("o/r"));
        for s in ["o/r", "tab@node", "-@node", "a/b/c@x", "/r@x", "o/@x", "o/r@"] {
            assert_eq!(repo_of(s), None, "{s}");
        }
        assert_eq!(whole_repo("o/r"), Some("o/r"));
        assert_eq!(whole_repo("o/r@main"), None);
        assert_eq!(whole_repo("tab"), None);
    }

    /// A node's hello says which commit its build is from, and the fleet shows it; anything that isn't a commit is
    /// dropped (sc-8599).
    #[tokio::test]
    async fn a_nodes_build_commit_is_kept_and_listed() {
        let db = open_memory().await.unwrap();
        enrol(&db, "default", "laptop").await.unwrap();
        node_seen(&db, "default", "laptop", "m", "u", "0.4.25", Some("abc1234def56")).await.unwrap();
        let n = &nodes(&db, "default").await.unwrap()[0];
        assert_eq!((n.version.as_deref(), n.commit.as_deref()), (Some("0.4.25"), Some("abc1234def56")));
        assert_eq!(serde_json::to_value(n).unwrap()["commit"], "abc1234def56");
        node_seen(&db, "default", "laptop", "m", "u", "0.4.25", Some("<script>")).await.unwrap();
        assert_eq!(nodes(&db, "default").await.unwrap()[0].commit, None);
    }

    /// Migrations are numbered 1 upwards, each once, with no gaps: two sessions that each added the next number on
    /// their own branch collide once one rebases onto the other, and this fails until one takes the next free number
    /// (sc-8040; `scripts/check-migrations` also checks a push against what main had).
    #[test]
    fn migrations_are_numbered_one_after_another() {
        let versions: Vec<i64> = sqlx::migrate!("./migrations").migrations.iter().map(|m| m.version).collect();
        let expected: Vec<i64> = (1..=versions.len() as i64).collect();
        assert_eq!(versions, expected, "renumber the newest migration to the next free number");
    }

    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn tokens_find_their_node_and_reenrolling_replaces_the_token() {
        let db = open_memory().await.unwrap();
        let t1 = enrol(&db, DEFAULT_TENANT, "laptop").await.unwrap();
        assert_eq!(node_for_token(&db, &t1).await.unwrap(), Some(("default".into(), "laptop".into())));
        assert_eq!(check_key(&db, DEFAULT_TENANT, "laptop", "age1a").await.unwrap(), Ok(()));
        assert_eq!(check_key(&db, DEFAULT_TENANT, "laptop", "age1a").await.unwrap(), Ok(()));
        assert!(check_key(&db, DEFAULT_TENANT, "laptop", "age1b").await.unwrap().is_err());
        let t2 = enrol(&db, DEFAULT_TENANT, "laptop").await.unwrap();
        assert_eq!(
            check_key(&db, DEFAULT_TENANT, "laptop", "age1b").await.unwrap(),
            Ok(()),
            "enrolling again resets the key"
        );
        assert_eq!(node_for_token(&db, &t1).await.unwrap(), None);
        assert!(node_for_token(&db, &t2).await.unwrap().is_some());
        assert!(enrol(&db, DEFAULT_TENANT, "bad name").await.is_err());
    }

    #[tokio::test]
    async fn a_view_token_comes_from_its_hash_at_start_and_never_another_scope() {
        let db = open_memory().await.unwrap();
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("view-token");
        view_token_at_start(&db, DEFAULT_TENANT, "dashboard", &file).await.unwrap();
        assert!(token_scope(&db, "flt_one").await.unwrap().is_none(), "no file, no token");
        std::fs::write(&file, format!("{}\n", hash("flt_one"))).unwrap();
        view_token_at_start(&db, DEFAULT_TENANT, "dashboard", &file).await.unwrap();
        assert_eq!(token_scope(&db, "flt_one").await.unwrap(), Some(("default".into(), "view".into())));
        std::fs::write(&file, hash("flt_two")).unwrap();
        view_token_at_start(&db, DEFAULT_TENANT, "dashboard", &file).await.unwrap();
        assert!(token_scope(&db, "flt_one").await.unwrap().is_none(), "the old one stops working");
        assert_eq!(token_scope(&db, "flt_two").await.unwrap(), Some(("default".into(), "view".into())));
        let admin = add_token(&db, DEFAULT_TENANT, "ops", "admin").await.unwrap();
        view_token_at_start(&db, DEFAULT_TENANT, "ops", &file).await.unwrap();
        assert_eq!(token_scope(&db, &admin).await.unwrap(), Some(("default".into(), "admin".into())));
        std::fs::write(&file, "not a hash").unwrap();
        assert!(view_token_at_start(&db, DEFAULT_TENANT, "dashboard", &file).await.is_err());
    }

    #[tokio::test]
    async fn a_send_token_makes_its_service_a_member_of_its_tenant() {
        let db = open_memory().await.unwrap();
        let read = add_token(&db, DEFAULT_TENANT, "deck-read", "read").await.unwrap();
        let send = add_token(&db, DEFAULT_TENANT, "quietdeck", "send").await.unwrap();
        assert!(add_token(&db, DEFAULT_TENANT, "x", "write").await.is_err(), "only read, admin, send and approve");
        assert!(add_token(&db, DEFAULT_TENANT, "x", "approve").await.is_err(), "an approve token needs an owner");
        let deck = add_scoped_token(&db, DEFAULT_TENANT, "deck", "approve", Some("p_sam"), None).await.unwrap();
        assert_eq!(token_owner(&db, &deck).await.unwrap().unwrap().3.as_deref(), Some("p_sam"));
        assert_eq!(token_info(&db, &send).await.unwrap(), Some(("default".into(), "send".into(), "quietdeck".into())));
        assert_eq!(token_scope(&db, &read).await.unwrap(), Some(("default".into(), "read".into())));
        let before = crate::directory::Fleet::version(&db).await.unwrap();
        let fleet = crate::directory::Fleet::load(&db).await.unwrap();
        let t = fleet.tenants.first().unwrap();
        assert!(t.is_member(&fleet, "service:quietdeck"));
        assert!(!t.is_member(&fleet, "service:deck-read"), "a read token isn't a sender");
        assert!(!t.is_member(&fleet, "service:other"));
        add_token(&db, DEFAULT_TENANT, "another", "send").await.unwrap();
        assert_ne!(crate::directory::Fleet::version(&db).await.unwrap(), before, "a new send token is seen");
    }

    /// sc-10308: an endpoint's owner decides who reads it, and moving it isn't audited, so the snapshot sees the move.
    #[tokio::test]
    async fn an_endpoints_new_owner_is_seen_at_once() {
        let db = open_memory().await.unwrap();
        let (e, _) = add_endpoint(&db, DEFAULT_TENANT, "sentry", "errors", None, false).await.unwrap();
        let before = crate::directory::Fleet::version(&db).await.unwrap();
        set_endpoint_owner(&db, DEFAULT_TENANT, &e.id, Some("laptop")).await.unwrap();
        let after = crate::directory::Fleet::version(&db).await.unwrap();
        assert_ne!(after, before);
        let fleet = crate::directory::Fleet::load(&db).await.unwrap();
        assert_eq!(fleet.endpoints.get(&(DEFAULT_TENANT.into(), "sentry".into())), Some(&Some("laptop".into())));
        set_endpoint_owner(&db, DEFAULT_TENANT, &e.id, Some("mac")).await.unwrap();
        assert_ne!(crate::directory::Fleet::version(&db).await.unwrap(), after, "and every move after it");
    }

    fn ev(kind: &str, body: serde_json::Value) -> fleetlayer_protocol::ext::Event {
        fleetlayer_protocol::ext::Event {
            channel: "ci".into(),
            kind: kind.into(),
            subject: Some("o/r".into()),
            at: jiff::Timestamp::now(),
            dedupe_key: None,
            summary: kind.into(),
            body,
        }
    }

    /// A subscription's filters (sc-9345): `--kind` keeps only its kinds, `--failures` drops CI results that didn't
    /// fail and nothing else, and GitHub Actions' check suites and check runs never reach anyone (its workflow runs do).
    /// A target with two subscriptions gets an event either one takes, once.
    #[tokio::test]
    async fn a_subscriptions_kinds_and_failures_filter_what_it_hears() {
        let db = open_memory().await.unwrap();
        let repo = |target: &str, kinds: &[&str], failures: bool| Subscription {
            channel: "ci".into(),
            subject: Some("o/r".into()),
            target: target.into(),
            kinds: kinds.iter().map(|k| k.to_string()).collect(),
            failures,
            ..Default::default()
        };
        subscribe(&db, DEFAULT_TENANT, &repo("all@n", &[], false)).await.unwrap();
        subscribe(&db, DEFAULT_TENANT, &repo("talk@n", &["github.issues", "github.issue_comment"], false))
            .await
            .unwrap();
        subscribe(&db, DEFAULT_TENANT, &repo("fails@n", &[], true)).await.unwrap();
        let to =
            async |e: &fleetlayer_protocol::ext::Event| targets(&db, DEFAULT_TENANT, e, Some("o/r")).await.unwrap();
        let issue = ev("github.issues", json!({"action": "opened"}));
        assert_eq!(to(&issue).await, ["all@n", "fails@n", "talk@n"]);
        let passed = ev("github.workflow_run", json!({"action": "completed", "conclusion": "success"}));
        assert_eq!(to(&passed).await, ["all@n"]);
        for c in ["failure", "timed_out", "startup_failure"] {
            let failed = ev("github.workflow_run", json!({"action": "completed", "conclusion": c}));
            assert_eq!(to(&failed).await, ["all@n", "fails@n"], "{c}");
        }
        let cancelled = ev("github.workflow_run", json!({"action": "completed", "conclusion": "cancelled"}));
        assert_eq!(to(&cancelled).await, ["all@n"]);
        let going = ev("github.workflow_run", json!({"action": "in_progress"}));
        assert_eq!(to(&going).await, ["all@n"], "a run still going hasn't failed");
        assert_eq!(to(&ev("circleci.workflow-completed", json!({"status": "failed"}))).await, ["all@n", "fails@n"]);
        assert_eq!(to(&ev("circleci.workflow-completed", json!({"status": "success"}))).await, ["all@n"]);
        assert_eq!(to(&ev("github.status", json!({"state": "error"}))).await, ["all@n", "fails@n"]);
        // GitHub Actions' suites repeat its runs; another app's suite is that app's result.
        let actions = json!({"action": "completed", "conclusion": "failure", "app": "github-actions"});
        assert!(to(&ev("github.check_suite", actions.clone())).await.is_empty());
        assert!(to(&ev("github.check_run", actions)).await.is_empty());
        let circle = json!({"action": "completed", "conclusion": "failure", "app": "circleci-checks"});
        assert_eq!(to(&ev("github.check_suite", circle)).await, ["all@n", "fails@n"]);
        // Kept and listed; subscribing again replaces the filters; one subscription that takes it is enough.
        let listed = subscriptions(&db, DEFAULT_TENANT).await.unwrap();
        let talk = listed.iter().find(|s| s.target == "talk@n").unwrap();
        assert_eq!(talk.kinds, ["github.issues", "github.issue_comment"]);
        assert!(listed.iter().find(|s| s.target == "fails@n").unwrap().failures);
        subscribe(&db, DEFAULT_TENANT, &repo("talk@n", &["github.workflow_run"], true)).await.unwrap();
        assert_eq!(to(&issue).await, ["all@n", "fails@n"]);
        let whole = Subscription { subject: None, ..repo("talk@n", &[], false) };
        subscribe(&db, DEFAULT_TENANT, &whole).await.unwrap();
        assert_eq!(to(&issue).await, ["all@n", "fails@n", "talk@n"]);
    }

    /// `--actions`, `--skip-bots` and `--skip-author` (sc-9351): only the actions named, nothing by a bot or a
    /// skipped login (as author or as whoever acted), an event without an action kept, CI results untouched by all
    /// three; kept, listed and replaced like the other filters.
    #[tokio::test]
    async fn actions_bots_and_authors_filter_what_a_subscription_hears() {
        let db = open_memory().await.unwrap();
        let quiet = Subscription {
            channel: "ci".into(),
            subject: Some("o/r".into()),
            target: "coord@n".into(),
            actions: vec!["opened".into(), "created".into()],
            skip_bots: true,
            skip_authors: vec!["dana".into()],
            ..Default::default()
        };
        subscribe(&db, DEFAULT_TENANT, &quiet).await.unwrap();
        let hears = async |kind: &str, body: serde_json::Value| {
            !targets(&db, DEFAULT_TENANT, &ev(kind, body), Some("o/r")).await.unwrap().is_empty()
        };
        assert!(hears("github.issue_comment", json!({"action": "created", "author": "carol"})).await);
        assert!(!hears("github.issue_comment", json!({"action": "edited", "author": "carol"})).await);
        assert!(!hears("github.pull_request", json!({"action": "synchronize", "author": "carol"})).await);
        assert!(!hears("github.issue_comment", json!({"action": "created", "author": "b[bot]", "bot": true})).await);
        assert!(!hears("github.issues", json!({"action": "opened", "author": "DANA"})).await, "case ignored");
        assert!(!hears("github.issue_comment", json!({"action": "created", "author": "e", "sender": "dana"})).await);
        assert!(hears("github.push", json!({"author": "carol"})).await, "no action: kept");
        let bot_failed = json!({"action": "completed", "conclusion": "failure", "author": "b[bot]", "bot": true});
        assert!(hears("github.workflow_run", bot_failed).await, "CI results go by --failures alone");
        assert!(hears("circleci.job-completed", json!({"status": "failed"})).await);
        let listed = subscriptions(&db, DEFAULT_TENANT).await.unwrap();
        assert_eq!(listed[0].actions, ["opened", "created"]);
        assert!(listed[0].skip_bots);
        assert_eq!(listed[0].skip_authors, ["dana"]);
        let json = serde_json::to_value(&listed[0]).unwrap();
        assert_eq!(json["skipBots"], true, "{json}");
        subscribe(&db, DEFAULT_TENANT, &Subscription { actions: vec![], skip_bots: false, ..quiet }).await.unwrap();
        assert!(hears("github.issue_comment", json!({"action": "edited", "author": "b[bot]", "bot": true})).await);
        assert!(!hears("github.issues", json!({"action": "opened", "author": "dana"})).await, "skip_authors kept");
    }

    #[tokio::test]
    async fn subscriptions_match_whole_channels_and_subjects() {
        let db = open_memory().await.unwrap();
        let sub = |subject: Option<&str>, target: &str| Subscription {
            channel: "ci".into(),
            subject: subject.map(str::to_string),
            target: target.into(),
            start: None,
            ..Default::default()
        };
        subscribe(&db, DEFAULT_TENANT, &sub(None, "sre@server")).await.unwrap();
        subscribe(&db, DEFAULT_TENANT, &sub(Some("repo@fix"), "fix@laptop")).await.unwrap();
        subscribe(&db, DEFAULT_TENANT, &sub(Some("repo@fix"), "fix@laptop")).await.unwrap();
        let e = ev("github.workflow_run", json!({"conclusion": "success"}));
        assert_eq!(targets(&db, DEFAULT_TENANT, &e, Some("repo@fix")).await.unwrap(), ["fix@laptop", "sre@server"]);
        assert_eq!(targets(&db, DEFAULT_TENANT, &e, Some("repo@main")).await.unwrap(), ["sre@server"]);
        assert!(unsubscribe(&db, DEFAULT_TENANT, &sub(None, "sre@server")).await.unwrap());
        assert!(targets(&db, DEFAULT_TENANT, &e, None).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_session_reads_the_events_it_missed_once() {
        let db = open_memory().await.unwrap();
        let t = DEFAULT_TENANT;
        let ev = |ch: &str, key: &str| fleetlayer_protocol::ext::Event {
            channel: ch.into(),
            kind: "matrix.message".into(),
            subject: None,
            at: jiff::Timestamp::now(),
            dedupe_key: Some(key.into()),
            summary: format!("{ch} {key}"),
            body: serde_json::json!({"text": key}),
        };
        let deliver = |ok_a: bool| {
            serde_json::json!([{"target": "a@n", "ok": ok_a, "error": if ok_a { None } else { Some("a@n is offline") }},
                               {"target": "b@n", "ok": true}])
        };
        for (ch, key, ok_a) in [("alerts", "1", false), ("alerts", "2", true), ("ci", "3", false)] {
            let id = add_event(&db, t, &ev(ch, key), "src").await.unwrap().unwrap();
            event_delivered(&db, id, &deliver(ok_a)).await.unwrap();
        }
        let keys = |v: &[serde_json::Value]| {
            v.iter().map(|e| e["body"]["text"].as_str().unwrap().to_string()).collect::<Vec<_>>()
        };
        let peek = missed_events(&db, t, "a@n", None, false, true, 50).await.unwrap();
        assert_eq!(keys(&peek), ["1", "3"], "only the failed deliveries");
        assert_eq!(peek[0]["error"], "a@n is offline");
        assert_eq!(peek[0]["delivered"], false);
        let alerts = missed_events(&db, t, "a@n", Some("alerts"), false, false, 50).await.unwrap();
        assert_eq!(keys(&alerts), ["1"]);
        let rest = missed_events(&db, t, "a@n", None, false, false, 50).await.unwrap();
        assert_eq!(keys(&rest), ["3"], "the mark moved past 1 (and 2)");
        assert!(missed_events(&db, t, "a@n", None, false, false, 50).await.unwrap().is_empty(), "read once");
        assert!(missed_events(&db, t, "b@n", None, false, false, 50).await.unwrap().is_empty(), "b missed nothing");
        let all = missed_events(&db, t, "b@n", None, true, true, 50).await.unwrap();
        assert_eq!(keys(&all), ["1", "2", "3"]);
        assert!(missed_events(&db, t, "c@n", None, true, true, 50).await.unwrap().is_empty(), "never sent any");
    }

    #[tokio::test]
    async fn a_github_secret_from_before_the_rename_still_verifies() {
        let db = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        let mut old = sqlx::migrate!("./migrations");
        old.migrations = std::borrow::Cow::Owned(old.migrations.iter().filter(|m| m.version <= 41).cloned().collect());
        old.run(&db).await.unwrap();
        sqlx::query(
            "INSERT INTO endpoints (tenant, id, secret_hash, label, channel, created_at, github_secret)
             VALUES ('default', 'ep1', ?, 'github', 'ci', 0, 'signing')",
        )
        .bind(hash("path"))
        .execute(&db)
        .await
        .unwrap();
        // Two labels that differ only in case, as nothing stopped before.
        sqlx::query(
            "INSERT INTO endpoints (tenant, id, secret_hash, label, channel, created_at) VALUES ('default', 'ep2', 'x', 'GitHub', 'ci', 0)",
        )
        .execute(&db)
        .await
        .unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        let labels: Vec<String> = endpoints(&db, DEFAULT_TENANT).await.unwrap().into_iter().map(|e| e.label).collect();
        assert_eq!(labels, ["GitHub-ep2", "github"], "the later one is renamed, so the unique index holds");
        let (_, e) = endpoint_for(&db, "ep1", "path").await.unwrap().unwrap();
        assert_eq!(e.signing_secret.as_deref(), Some("signing"));
        assert!(e.signed && e.config.is_empty() && e.owner.is_none());
    }

    #[tokio::test]
    async fn an_endpoint_needs_its_secret_and_events_dedupe() {
        let db = open_memory().await.unwrap();
        let (e, secret) = add_endpoint(&db, DEFAULT_TENANT, "github", "ci", None, false).await.unwrap();
        assert!(endpoint_for(&db, &e.id, &secret).await.unwrap().is_some());
        assert!(endpoint_for(&db, &e.id, "wrong").await.unwrap().is_none());
        let ev = fleetlayer_protocol::ext::Event {
            channel: "ci".into(),
            kind: "ci.failed".into(),
            subject: None,
            at: jiff::Timestamp::now(),
            dedupe_key: Some("k1".into()),
            summary: "s".into(),
            body: serde_json::Value::Null,
        };
        assert!(add_event(&db, DEFAULT_TENANT, &ev, "test").await.unwrap().is_some());
        assert!(add_event(&db, DEFAULT_TENANT, &ev, "test").await.unwrap().is_none());

        // Rotated: the old path secret stops working, the new one works, the signing secret stays.
        set_signing_secret(&db, DEFAULT_TENANT, &e.id, Some("signing")).await.unwrap();
        let config = crate::endpoint_config::EndpointConfig {
            filters: vec!["workflow.status=failed".into()],
            ..Default::default()
        };
        assert!(set_endpoint_config(&db, DEFAULT_TENANT, &e.id, &config).await.unwrap());
        assert_eq!(find_endpoint(&db, DEFAULT_TENANT, "github").await.unwrap().config, config, "found by its label");
        assert!(find_endpoint(&db, DEFAULT_TENANT, "nope").await.is_err());
        let (e, secret) = {
            let new = rotate_endpoint(&db, DEFAULT_TENANT, &e.id).await.unwrap().unwrap();
            assert!(endpoint_for(&db, &e.id, &secret).await.unwrap().is_none(), "the old URL is dead");
            (e, new)
        };
        let (_, rotated) = endpoint_for(&db, &e.id, &secret).await.unwrap().unwrap();
        assert_eq!(rotated.signing_secret.as_deref(), Some("signing"));
        assert_eq!(rotated.config, config, "its settings stay too");
        assert!(rotated.signed);
        assert!(rotate_endpoint(&db, DEFAULT_TENANT, "nope").await.unwrap().is_none());

        // Removed: its URL stops working, and the events it brought in stay.
        assert!(!remove_endpoint(&db, "another-tenant", &e.id).await.unwrap(), "only in its own tenant");
        assert!(remove_endpoint(&db, DEFAULT_TENANT, &e.id).await.unwrap());
        assert!(endpoint_for(&db, &e.id, &secret).await.unwrap().is_none());
        assert!(endpoints(&db, DEFAULT_TENANT).await.unwrap().is_empty());
        assert_eq!(recent_events(&db, DEFAULT_TENANT, 10).await.unwrap().len(), 1);
        assert!(!remove_endpoint(&db, DEFAULT_TENANT, &e.id).await.unwrap());
    }

    #[tokio::test]
    async fn a_subscription_follows_the_session_that_made_it_while_it_runs() {
        let db = open_memory().await.unwrap();
        let t = DEFAULT_TENANT;
        let live = |id: &str, tab: &str| serde_json::json!({"sessionId": id, "meta": {"tab": tab, "running": true}});
        replace_sessions(&db, t, "n", &[live("s1", "ci")]).await.unwrap();
        let s = Subscription { channel: "ci".into(), target: "ci@n".into(), ..Default::default() };
        subscribe(&db, t, &s).await.unwrap();
        let e = fleetlayer_protocol::ext::Event {
            channel: "ci".into(),
            kind: "ci.done".into(),
            subject: None,
            at: jiff::Timestamp::now(),
            dedupe_key: None,
            summary: "done".into(),
            body: serde_json::Value::Null,
        };
        assert_eq!(targets(&db, t, &e, None).await.unwrap(), vec!["ci@n"]);
        // Renamed: its events follow it.
        replace_sessions(&db, t, "n", &[live("s1", "ci-2")]).await.unwrap();
        assert_eq!(targets(&db, t, &e, None).await.unwrap(), vec!["ci-2@n"]);
        // Gone: to the tab, as before, which a fresh session there gets.
        replace_sessions(&db, t, "n", &[live("s2", "ci")]).await.unwrap();
        assert_eq!(targets(&db, t, &e, None).await.unwrap(), vec!["ci@n"]);
    }

    #[tokio::test]
    async fn a_subscription_made_under_a_sessions_id_is_its_own_once_it_has_a_tab() {
        let db = open_memory().await.unwrap();
        let t = DEFAULT_TENANT;
        // Made by its ID address before the plane knew the session: no `session` recorded (sc-12470).
        let s = Subscription {
            channel: "ci".into(),
            subject: Some("repo@branch".into()),
            target: "s1@n".into(),
            ..Default::default()
        };
        subscribe(&db, t, &s).await.unwrap();
        let live = serde_json::json!({"sessionId": "s1", "meta": {"tab": "policy", "running": true}});
        replace_sessions(&db, t, "n", &[live]).await.unwrap();
        let e = fleetlayer_protocol::ext::Event {
            channel: "ci".into(),
            kind: "ci.done".into(),
            subject: Some("repo@branch".into()),
            at: jiff::Timestamp::now(),
            dedupe_key: None,
            summary: "done".into(),
            body: serde_json::Value::Null,
        };
        assert_eq!(targets(&db, t, &e, Some("repo@branch")).await.unwrap(), vec!["policy@n"], "heard by its name");
        let by_tab = Subscription { target: "policy@n".into(), ..s.clone() };
        assert!(unsubscribe(&db, t, &by_tab).await.unwrap(), "undone by its name");
        assert!(targets(&db, t, &e, Some("repo@branch")).await.unwrap().is_empty());
    }
}
