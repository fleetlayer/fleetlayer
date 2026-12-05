//! The tamper-evident audit log of access decisions: an append-only Merkle tree (RFC 6962 hashing, `fleetlayer-tlog`).
//!
//! - Every decision is written before the request goes ahead; when it can't be written, the request is refused (the
//!   caller fails closed).
//! - Each row is a leaf: its fields encoded as an [`fleetlayer_tlog::AuditEntry`], with the signed statement of
//!   whoever acted when it wasn't the control plane. The tree's hashes are stored beside the rows, in the order they
//!   become known, so a proof takes O(log n) lookups.
//! - Each row also keeps the log key's signature on the checkpoint of the tree as that row left it (its size and root,
//!   a C2SP signed note). Every root covers every row before it, so changing, reordering or removing any row breaks
//!   the signature of every row after it, and someone without the key can't sign them again. The key is derived from
//!   the secret in `--audit-key-file`; without one, from a fixed seed, which catches accidents and naive edits but not
//!   someone who can sign again. `audit verify` says which.
//! - Removing the newest rows leaves a valid log, which a checkpoint kept elsewhere catches: with `--audit-anchor-dir`,
//!   the latest checkpoint and the tree's tiles (C2SP tlog-tiles, hashes only) are published to that folder every
//!   minute the log grew, with an hourly history that's never overwritten (another machine's disk, a git checkout,
//!   write-once storage). A published checkpoint is replaced only by one whose tree contains it unchanged.
//! - Rows written before the log was a tree keep their HMAC chain, which `audit verify` still checks.
//! - Repeats of one denial (or one request waiting for approval) within a minute are written as one row with a count,
//!   so a looping agent can't flood it.
//! - SQL triggers make the tables append-only.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;

use fleetlayer_tlog::tiles::{self, Tile};
use fleetlayer_tlog::tree::{self, Hash};
use fleetlayer_tlog::{Actor, AuditEntry, Checkpoint, Frontier, NoteSigner, NoteVerifier};
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use sqlx::Row;
use tokio::sync::Mutex;

use crate::db::{Db, now_ms};

const REPEAT_WINDOW_MS: i64 = 60_000;
/// Tries of a write that finds the database busy, and the pause before each retry.
const WRITE_TRIES: u32 = 3;
const RETRY_AFTER: [Duration; 2] = [Duration::from_millis(250), Duration::from_secs(1)];
/// How long `/healthz` reports degraded after a write failed.
pub const DEGRADED_FOR: Duration = Duration::from_secs(300);
/// How often the latest checkpoint is published while the log grows.
const PUBLISH_EVERY: Duration = Duration::from_secs(60);
/// How often a checkpoint is added to the published history.
const HISTORY_EVERY: Duration = Duration::from_secs(3600);
/// Rows read at a time when the whole log is walked.
const PAGE: i64 = 2000;
/// Problems listed before `verify` only counts them.
const MAX_LISTED: usize = 20;
/// What the log key is derived from when no key file is given: public, so anyone could sign such checkpoints.
const UNKEYED: &[u8] = b"fleetlayer-audit-unkeyed";
/// The published checkpoint's file in the anchor folder (C2SP tlog-tiles).
pub const CHECKPOINT_FILE: &str = "checkpoint";
/// The anchor folder's history of checkpoints, one file per size, never overwritten.
pub const HISTORY_DIR: &str = "checkpoints";
/// What the old HMAC chain's first row names as the hash before it.
const LEGACY_GENESIS: &str = "genesis";
/// The decision of the entry the control plane writes when the stored tree no longer matches what it signed.
pub const MISMATCH: &str = "mismatch";

/// Run `op`, again after a pause while it fails with SQLite's busy or locked, up to [`WRITE_TRIES`] times in all.
async fn retry_busy<F, Fut, T>(mut op: F) -> anyhow::Result<T>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<T>>,
{
    let mut tries = 1;
    loop {
        match op().await {
            Err(e) if tries < WRITE_TRIES && crate::db::is_busy(&e) => {
                tracing::warn!("audit: the database is busy ({e}); trying again");
                tokio::time::sleep(RETRY_AFTER[(tries - 1) as usize]).await;
                tries += 1;
            }
            r => return r,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// `allowed`, `denied`, `audit` (an audit rule would have refused it).
    pub decision: String,
    pub subject: String,
    pub verb: String,
    pub target: String,
    pub reason: String,
}

/// The log's signing key, from the audit key file's secret (or [`UNKEYED`]). Its name, the checkpoints' origin, comes
/// from its public key, so two logs never share one.
pub fn log_signer(key: Option<&[u8]>) -> NoteSigner {
    let mut h = Sha256::new();
    h.update(b"fleetlayer-audit-log-key/1\0");
    h.update(key.unwrap_or(UNKEYED));
    let seed: [u8; 32] = h.finalize().into();
    let public = fleetlayer_tlog::note::ed25519_public(&seed);
    let name = format!("fleetlayer-audit/{}", &hex::encode(Sha256::digest(public))[..16]);
    NoteSigner::from_seed(&name, &seed).expect("a valid key name")
}

pub struct Audit {
    signer: NoteSigner,
    /// The audit key file's secret, for the HMAC chain of rows from before the tree.
    key: Option<Vec<u8>>,
    /// Where checkpoints and tiles are published (`--audit-anchor-dir`), for `GET /v1/audit/verify`.
    anchors: Option<PathBuf>,
    write: Mutex<()>,
    /// The last time a row couldn't be written, and why: `/healthz` reports degraded for a while after.
    failed: std::sync::Mutex<Option<(std::time::Instant, String)>>,
    /// Denials seen again within the window: key → (first seen, repeats since, entry).
    repeats: Mutex<HashMap<String, (i64, i64, String, Entry)>>,
    /// Since when `/healthz` has found the database busy (no connection free), while it is.
    pub db_busy_since: std::sync::Mutex<Option<std::time::Instant>>,
}

const ROW_COLUMNS: &str =
    "tenant, seq, at, decision, subject, verb, target, reason, count, actor_alg, actor_kid, actor_signed, sig";

/// A stored row as the tree's leaf. The actor's three columns are all set or all empty: anything else is a row someone
/// changed.
fn row_entry(r: &sqlx::sqlite::SqliteRow) -> Result<AuditEntry, String> {
    let actor = match (
        r.get::<Option<String>, _>("actor_alg"),
        r.get::<Option<String>, _>("actor_kid"),
        r.get::<Option<Vec<u8>>, _>("actor_signed"),
    ) {
        (Some(alg), Some(kid), Some(signed)) => Some(Actor { alg, kid, signed }),
        (None, None, None) => None,
        _ => return Err("its actor's columns are only partly set".into()),
    };
    Ok(AuditEntry {
        tenant: r.get("tenant"),
        at: r.get("at"),
        decision: r.get("decision"),
        subject: r.get("subject"),
        verb: r.get("verb"),
        target: r.get("target"),
        reason: r.get("reason"),
        count: r.get("count"),
        actor,
    })
}

fn to_hash(b: Vec<u8>) -> anyhow::Result<Hash> {
    Hash::try_from(b).map_err(|_| anyhow::anyhow!("a stored audit hash isn't 32 bytes"))
}

/// The stored hashes at `indexes`.
async fn fetch_hashes<'c, E>(ex: E, indexes: &[u64]) -> anyhow::Result<HashMap<u64, Hash>>
where
    E: sqlx::Executor<'c, Database = sqlx::Sqlite>,
{
    if indexes.is_empty() {
        return Ok(HashMap::new());
    }
    let list = indexes.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",");
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!("SELECT idx, hash FROM audit_hashes WHERE idx IN ({list})")))
        .fetch_all(ex)
        .await?;
    rows.into_iter().map(|r| Ok((r.get::<i64, _>(0) as u64, to_hash(r.get(1))?))).collect()
}

/// The root of the stored tree's first `size` leaves.
async fn stored_root(conn: &mut sqlx::SqliteConnection, size: u64) -> anyhow::Result<Hash> {
    let need = tree::needed(|get| tree::tree_hash(size, get));
    let have = fetch_hashes(&mut *conn, &need).await?;
    Ok(tree::tree_hash(size, |i| have.get(&i).copied())?)
}

/// How many leaves the stored hashes cover: the n with `stored_count(n)` hashes.
fn leaves_for(hashes: u64) -> Option<u64> {
    // stored_count grows by at least one a leaf, so n ≤ hashes.
    let (mut lo, mut hi) = (0u64, hashes);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if tree::stored_count(mid) <= hashes { lo = mid } else { hi = mid - 1 }
    }
    (tree::stored_count(lo) == hashes).then_some(lo)
}

async fn hash_count<'c, E>(ex: E) -> anyhow::Result<u64>
where
    E: sqlx::Executor<'c, Database = sqlx::Sqlite>,
{
    let n: Option<i64> = sqlx::query_scalar("SELECT MAX(idx) + 1 FROM audit_hashes").fetch_one(ex).await?;
    Ok(n.unwrap_or(0) as u64)
}

fn lp(out: &mut Vec<u8>, v: &str) {
    out.extend_from_slice(&(v.len() as u64).to_be_bytes());
    out.extend_from_slice(v.as_bytes());
}

fn empty_entry() -> AuditEntry {
    AuditEntry {
        tenant: String::new(),
        at: 0,
        decision: String::new(),
        subject: String::new(),
        verb: String::new(),
        target: String::new(),
        reason: String::new(),
        count: 0,
        actor: None,
    }
}

impl Audit {
    pub fn new(key: Option<Vec<u8>>) -> Audit {
        Audit {
            signer: log_signer(key.as_deref()),
            key,
            anchors: None,
            write: Mutex::new(()),
            failed: Default::default(),
            repeats: Mutex::default(),
            db_busy_since: Default::default(),
        }
    }

    pub fn with_anchors(mut self, dir: Option<PathBuf>) -> Audit {
        self.anchors = dir;
        self
    }

    pub fn anchors(&self) -> Option<&Path> {
        self.anchors.as_deref()
    }

    /// The key that checks this log's checkpoints, written `<name>+<id>+<key>`.
    pub fn verifier(&self) -> NoteVerifier {
        self.signer.verifier()
    }

    /// Why the audit log is failing, if a write failed within the last [`DEGRADED_FOR`].
    pub fn degraded(&self) -> Option<String> {
        let failed = self.failed.lock().unwrap_or_else(|e| e.into_inner());
        failed.as_ref().filter(|(at, _)| at.elapsed() < DEGRADED_FOR).map(|(_, why)| why.clone())
    }

    fn failed(&self, why: String) {
        *self.failed.lock().unwrap_or_else(|e| e.into_inner()) = Some((std::time::Instant::now(), why));
    }

    pub fn keyed(&self) -> bool {
        self.key.is_some()
    }

    /// The old HMAC chain's hash of a row from before the tree.
    fn legacy_hash(&self, seq: i64, e: &AuditEntry, prev: &str) -> String {
        let mut b = Vec::new();
        for v in
            [&e.tenant, &seq.to_string(), &e.at.to_string(), &e.decision, &e.subject, &e.verb, &e.target, &e.reason]
        {
            lp(&mut b, v);
        }
        lp(&mut b, &e.count.to_string());
        lp(&mut b, prev);
        match &self.key {
            Some(k) => {
                let mut m = <Hmac<Sha256> as KeyInit>::new_from_slice(k).expect("HMAC takes any key length");
                m.update(&b);
                hex::encode(m.finalize().into_bytes())
            }
            None => hex::encode(Sha256::digest(&b)),
        }
    }

    /// The checkpoint of a tree of `size` leaves and `root`, by this log.
    fn checkpoint_of(&self, size: u64, root: Hash) -> Checkpoint {
        Checkpoint { origin: self.signer.name.clone(), size, root, extensions: vec![] }
    }

    /// Append one row. When the database is busy or locked (another process holds its write lock), it's tried again
    /// up to [`WRITE_TRIES`] times in all; a write that still fails marks the audit log degraded (`/healthz`).
    pub async fn write(&self, db: &Db, tenant: &str, e: &Entry, count: i64) -> anyhow::Result<()> {
        self.append(db, tenant, e, count, None, None).await.map(|_| ())
    }

    /// Append one row, with the signed statement of whoever acted; returns its leaf index. A node's statement (its
    /// name and seq) is recorded in `node_statements` in the same transaction, so the row and that record exist
    /// together or not at all.
    pub async fn append(
        &self,
        db: &Db,
        tenant: &str,
        e: &Entry,
        count: i64,
        actor: Option<Actor>,
        statement: Option<(&str, u64)>,
    ) -> anyhow::Result<u64> {
        let _guard = self.write.lock().await;
        let r = retry_busy(|| self.append_once(db, tenant, e, count, actor.clone(), statement)).await;
        match &r {
            Err(err) => {
                tracing::error!("audit: a decision couldn't be written: {err}");
                self.failed(format!("the audit log can't be written: {err}"));
            }
            // The stored tree had been changed: the evidence goes into the log itself, signed, so it outlives this
            // process, and the log isn't published again until someone looks (`audit verify`).
            Ok((_, Some(row))) => {
                let e = Entry {
                    decision: MISMATCH.into(),
                    subject: "fleetlayer-control".into(),
                    verb: "audit".into(),
                    target: "audit-log".into(),
                    reason: format!(
                        "the stored tree didn't match what row {row} signed: rows up to {row} were changed"
                    ),
                };
                if let Err(err) =
                    retry_busy(|| self.append_once(db, crate::db::DEFAULT_TENANT, &e, 1, None, None)).await
                {
                    tracing::error!("audit: recording the mismatch: {err}");
                }
            }
            Ok(_) => {}
        }
        r.map(|(index, _)| index)
    }

    async fn append_once(
        &self,
        db: &Db,
        tenant: &str,
        e: &Entry,
        count: i64,
        actor: Option<Actor>,
        statement: Option<(&str, u64)>,
    ) -> anyhow::Result<(u64, Option<u64>)> {
        let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
        let last =
            sqlx::query("SELECT seq, sig FROM audit_log ORDER BY seq DESC LIMIT 1").fetch_optional(&mut *tx).await?;
        let index = last.as_ref().map_or(0, |r| r.get::<i64, _>(0) as u64);
        catch_up(&mut tx, index).await?;
        // The stored tree must still be the one the last row signed. If it isn't, someone changed the database: say so
        // (degraded, and `audit verify` names the rows) but keep writing, since refusing every request would only help
        // whoever did it, and the rows they changed stay caught by the signatures after them.
        let mut mismatch = None;
        if let Some(sig) = last.as_ref().and_then(|r| r.get::<Option<Vec<u8>>, _>(1)) {
            let root = stored_root(&mut tx, index).await?;
            if !self.checkpoint_of(index, root).note(&self.verifier(), &sig).verified_by(&self.verifier()) {
                tracing::error!("audit: the stored tree doesn't match what row {index} signed");
                self.failed(format!(
                    "the audit log's stored tree doesn't match what row {index} signed: it was changed; run `audit verify`"
                ));
                mismatch = Some(index);
            }
        }
        let mut entry = AuditEntry {
            tenant: tenant.into(),
            at: now_ms(),
            decision: e.decision.clone(),
            subject: e.subject.clone(),
            verb: e.verb.clone(),
            target: e.target.clone(),
            reason: e.reason.clone(),
            count,
            actor,
        };
        entry.fit().map_err(|why| anyhow::anyhow!("an audit entry: {why}"))?;
        let leaf = entry.leaf();
        let need = tree::needed(|get| tree::append_hashes(index, leaf, get));
        let have = fetch_hashes(&mut *tx, &need).await?;
        let new = tree::append_hashes(index, leaf, |i| have.get(&i).copied())?;
        insert_hashes(&mut tx, tree::stored_count(index), &new).await?;
        let root = stored_root(&mut tx, index + 1).await?;
        let sig = self
            .checkpoint_of(index + 1, root)
            .signature(&self.signer)
            .map_err(|e| anyhow::anyhow!("signing the audit checkpoint: {e}"))?;
        let (alg, kid, signed) = match &entry.actor {
            Some(a) => (Some(a.alg.clone()), Some(a.kid.clone()), Some(a.signed.clone())),
            None => (None, None, None),
        };
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO audit_log ({ROW_COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
        )))
        .bind(&entry.tenant)
        .bind(index as i64 + 1)
        .bind(entry.at)
        .bind(&entry.decision)
        .bind(&entry.subject)
        .bind(&entry.verb)
        .bind(&entry.target)
        .bind(&entry.reason)
        .bind(count)
        .bind(alg)
        .bind(kid)
        .bind(signed)
        .bind(sig)
        .execute(&mut *tx)
        .await?;
        if let (Some((node, seq)), Some(a)) = (statement, &entry.actor) {
            sqlx::query("INSERT INTO node_statements (tenant, node, seq, idx, signed) VALUES (?, ?, ?, ?, ?)")
                .bind(&entry.tenant)
                .bind(node)
                .bind(seq as i64)
                .bind(index as i64)
                .bind(&a.signed)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok((index, mismatch))
    }

    /// Build the tree's hashes for rows that have none (rows from before the tree), and sign the tree with a row of
    /// the control plane's own when the newest row isn't signed yet. Run when the control plane starts.
    pub async fn seal(&self, db: &Db) -> anyhow::Result<()> {
        let unsigned = {
            let _guard = self.write.lock().await;
            let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
            let last = sqlx::query("SELECT seq, sig IS NULL FROM audit_log ORDER BY seq DESC LIMIT 1")
                .fetch_optional(&mut *tx)
                .await?;
            let rows = last.as_ref().map_or(0, |r| r.get::<i64, _>(0) as u64);
            catch_up(&mut tx, rows).await?;
            tx.commit().await?;
            last.is_some_and(|r| r.get::<bool, _>(1))
        };
        if unsigned {
            let e = Entry {
                decision: "changed".into(),
                subject: "fleetlayer-control".into(),
                verb: "audit".into(),
                target: "audit-log".into(),
                reason: "the audit log is a Merkle tree from here on; the rows before keep their HMAC chain".into(),
            };
            self.write(db, crate::db::DEFAULT_TENANT, &e, 1).await?;
        }
        Ok(())
    }

    /// Record a decision. A denial, or a request still waiting for the person (an agent asking again, the MCP gate
    /// waiting for an approval), seen again within a minute is counted, and written as one row when the minute is up
    /// ([`Audit::flush`]).
    pub async fn record(&self, db: &Db, tenant: &str, e: Entry) -> anyhow::Result<()> {
        if e.decision == "denied" || e.decision == "asked" {
            let key = format!("{tenant}\u{1f}{}\u{1f}{}\u{1f}{}\u{1f}{}", e.decision, e.subject, e.verb, e.target);
            let mut repeats = self.repeats.lock().await;
            if let Some(r) = repeats.get_mut(&key)
                && now_ms() - r.0 < REPEAT_WINDOW_MS
            {
                r.1 += 1;
                return Ok(());
            }
            repeats.insert(key, (now_ms(), 0, tenant.to_string(), e.clone()));
        }
        self.write(db, tenant, &e, 1).await
    }

    /// Write the counted repeats of denials whose minute is up.
    pub async fn flush(&self, db: &Db) -> anyhow::Result<()> {
        let due: Vec<(String, i64, Entry)> = {
            let mut repeats = self.repeats.lock().await;
            let now = now_ms();
            let keys: Vec<String> =
                repeats.iter().filter(|(_, r)| now - r.0 >= REPEAT_WINDOW_MS).map(|(k, _)| k.clone()).collect();
            keys.into_iter()
                .filter_map(|k| repeats.remove(&k))
                .filter(|r| r.1 > 0)
                .map(|(_, n, t, e)| (t, n, Entry { reason: format!("{} (repeated)", e.reason), ..e }))
                .collect()
        };
        for (tenant, n, e) in due {
            self.write(db, &tenant, &e, n).await?;
        }
        Ok(())
    }

    /// The signed checkpoint of the tree as row `size` left it, checked against this log's key: None when that row
    /// isn't there or isn't signed (it's from before the tree).
    pub async fn checkpoint(&self, db: &Db, size: u64) -> anyhow::Result<Option<String>> {
        let mut conn = db.acquire().await?;
        let sig: Option<Option<Vec<u8>>> = sqlx::query_scalar("SELECT sig FROM audit_log WHERE seq = ?")
            .bind(size as i64)
            .fetch_optional(&mut *conn)
            .await?;
        let Some(Some(sig)) = sig else { return Ok(None) };
        let root = stored_root(&mut conn, size).await?;
        let note = self.checkpoint_of(size, root).note(&self.verifier(), &sig);
        anyhow::ensure!(note.verified_by(&self.verifier()), "the stored tree doesn't match what row {size} signed");
        Ok(Some(note.to_string()))
    }

    /// The entry at leaf `index`, encoded as its leaf was (`AuditEntry::encode`).
    pub async fn entry(&self, db: &Db, index: u64) -> anyhow::Result<Option<Vec<u8>>> {
        let row = sqlx::query(sqlx::AssertSqlSafe(format!("SELECT {ROW_COLUMNS} FROM audit_log WHERE seq = ?")))
            .bind(index as i64 + 1)
            .fetch_optional(db)
            .await?;
        row.map(|r| row_entry(&r).map(|e| e.encode()).map_err(|why| anyhow::anyhow!("audit row {}: {why}", index + 1)))
            .transpose()
    }

    /// The latest signed checkpoint, if any.
    pub async fn latest_checkpoint(&self, db: &Db) -> anyhow::Result<Option<String>> {
        let size: Option<i64> =
            sqlx::query_scalar("SELECT MAX(seq) FROM audit_log WHERE sig IS NOT NULL").fetch_one(db).await?;
        match size {
            Some(s) => self.checkpoint(db, s as u64).await,
            None => Ok(None),
        }
    }

    /// Publish the latest checkpoint and the tiles it covers to `dir`, unless the checkpoint there is already it.
    /// The checkpoint there is replaced only by one whose tree contains it unchanged, never by a smaller or different
    /// tree: it's the evidence. One checkpoint an hour also goes into the history, never overwritten. Returns the size
    /// published.
    pub async fn publish(&self, db: &Db, dir: &Path) -> anyhow::Result<Option<u64>> {
        let mismatch: Option<i64> =
            sqlx::query_scalar("SELECT seq FROM audit_log WHERE verb = 'audit' AND decision = ? ORDER BY seq LIMIT 1")
                .bind(MISMATCH)
                .fetch_optional(db)
                .await?;
        if let Some(seq) = mismatch {
            anyhow::bail!(
                "row {seq} says the stored tree was changed: not publishing until it's looked into (`audit verify`)"
            );
        }
        let Some(note) = self.latest_checkpoint(db).await? else { return Ok(None) };
        let (cp, _) = Checkpoint::open(&note, &self.verifier()).map_err(|e| anyhow::anyhow!("{e}"))?;
        std::fs::create_dir_all(dir.join(HISTORY_DIR))?;
        let file = dir.join(CHECKPOINT_FILE);
        let published = match std::fs::read_to_string(&file) {
            Ok(text) => Some(Checkpoint::open(&text, &self.verifier()).map(|(c, _)| c).map_err(|e| {
                anyhow::anyhow!("{} isn't a checkpoint of this log ({e}): not overwriting it", file.display())
            })?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        if let Some(p) = &published {
            if p.size == cp.size && p.root == cp.root {
                return Ok(None);
            }
            anyhow::ensure!(
                p.size < cp.size,
                "{} holds a checkpoint of {} rows and the log has {}: not overwriting it",
                file.display(),
                p.size,
                cp.size
            );
            let mut conn = db.acquire().await?;
            let root = stored_root(&mut conn, p.size).await?;
            anyhow::ensure!(
                root == p.root,
                "the log no longer holds the {} rows of the published checkpoint unchanged: not overwriting it; run `audit verify`",
                p.size
            );
        }
        // Tiles first, so a published checkpoint's tiles are always there.
        let changed = tiles::changed_tiles(published.as_ref().map_or(0, |p| p.size), cp.size);
        for tile in &changed {
            let path = dir.join(tile.path());
            if !path.exists() {
                let data = tile_data(db, tile).await?;
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                write_atomic(&path, &data)?;
            }
        }
        let history = dir.join(HISTORY_DIR);
        let newest = std::fs::read_dir(&history)?.filter_map(|e| e.ok()?.metadata().ok()?.modified().ok()).max();
        if newest.is_none_or(|t| t.elapsed().unwrap_or_default() >= HISTORY_EVERY) {
            write_new(&history.join(cp.size.to_string()), note.as_bytes())?;
        }
        write_atomic(&file, note.as_bytes())?;
        // Only now: until the new checkpoint is written, the old one needs its own partial tiles.
        for tile in &changed {
            remove_older_partials(dir, tile);
        }
        Ok(Some(cp.size))
    }

    /// The proof that leaf `index` is in the tree of `size` leaves.
    pub async fn inclusion_proof(&self, db: &Db, index: u64, size: u64) -> anyhow::Result<Vec<Hash>> {
        let need = tree::needed(|get| tree::inclusion_proof(index, size, get));
        let have = fetch_hashes(db, &need).await?;
        Ok(tree::inclusion_proof(index, size, |i| have.get(&i).copied())?)
    }

    /// The proof that the tree of `old` leaves is a prefix of the tree of `new`.
    pub async fn consistency_proof(&self, db: &Db, old: u64, new: u64) -> anyhow::Result<Vec<Hash>> {
        let need = tree::needed(|get| tree::consistency_proof(old, new, get));
        let have = fetch_hashes(db, &need).await?;
        Ok(tree::consistency_proof(old, new, |i| have.get(&i).copied())?)
    }
}

async fn tile_data(db: &Db, tile: &Tile) -> anyhow::Result<Vec<u8>> {
    let have = fetch_hashes(db, &tile.hash_indexes()).await?;
    tile.data(|i| have.get(&i).copied()).ok_or_else(|| anyhow::anyhow!("tile {} has hashes missing", tile.path()))
}

/// Remove the partial copies of `tile` narrower than it: the spec allows it, and their hashes are all in it.
fn remove_older_partials(dir: &Path, tile: &Tile) {
    let base = Tile { width: tiles::WIDTH, ..*tile }.path();
    let Ok(rd) = std::fs::read_dir(dir.join(format!("{base}.p"))) else { return };
    for e in rd.flatten() {
        if e.file_name().to_str().and_then(|w| w.parse::<u64>().ok()).is_some_and(|w| w < tile.width) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}

/// Write a file that mustn't exist yet.
fn write_new(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
    f.write_all(data)?;
    f.sync_all()
}

async fn insert_hashes(conn: &mut sqlx::SqliteConnection, first: u64, hashes: &[Hash]) -> anyhow::Result<()> {
    for (k, h) in hashes.iter().enumerate() {
        sqlx::query("INSERT INTO audit_hashes (idx, hash) VALUES (?, ?)")
            .bind((first + k as u64) as i64)
            .bind(h.as_slice())
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// Give the first `rows` rows their hashes in the tree, where they have none yet (rows from before the tree).
async fn catch_up(conn: &mut sqlx::SqliteConnection, rows: u64) -> anyhow::Result<()> {
    let count = hash_count(&mut *conn).await?;
    if count == tree::stored_count(rows) {
        return Ok(());
    }
    let Some(done) = leaves_for(count).filter(|&n| n < rows) else {
        anyhow::bail!("the audit log's tree has {count} hashes, which doesn't fit its {rows} rows: run `audit verify`");
    };
    let need = tree::needed(|get| tree::tree_hash(done, get));
    let have = fetch_hashes(&mut *conn, &need).await?;
    let mut frontier = Frontier::resume(done, |i| have.get(&i).copied())?;
    tracing::info!(from = done, to = rows, "audit: building the tree's hashes for rows that have none");
    while frontier.size() < rows {
        let page = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {ROW_COLUMNS} FROM audit_log WHERE seq > ? ORDER BY seq LIMIT ?"
        )))
        .bind(frontier.size() as i64)
        .bind(PAGE)
        .fetch_all(&mut *conn)
        .await?;
        anyhow::ensure!(!page.is_empty(), "the audit log has fewer rows than its highest position");
        for r in &page {
            let seq: i64 = r.get("seq");
            anyhow::ensure!(seq as u64 == frontier.size() + 1, "audit row {} is missing", frontier.size() + 1);
            let entry = row_entry(r).map_err(|e| anyhow::anyhow!("audit row {seq}: {e}"))?;
            let first = tree::stored_count(frontier.size());
            let new = frontier.push(entry.leaf());
            insert_hashes(conn, first, &new).await?;
        }
    }
    Ok(())
}

/// Whether a line of [`verify`]'s report is a problem found, not one of its summary lines.
pub fn is_problem(line: &str) -> bool {
    !(line.starts_with("Audit log:")
        || line.starts_with("Rows from before the tree:")
        || line.starts_with("Published:")
        || line.starts_with("No anchor folder given")
        || line.starts_with("Result:")
        || line.ends_with("aren't published yet")
        || line.ends_with("aren't signed yet"))
}

/// A published checkpoint read back: where it is and what it says.
struct Published {
    file: PathBuf,
    cp: Checkpoint,
}

#[derive(Default)]
struct Problems {
    listed: Vec<String>,
    more: usize,
}

impl Problems {
    fn add(&mut self, p: String) {
        if self.listed.len() < MAX_LISTED { self.listed.push(p) } else { self.more += 1 }
    }
}

/// Every checkpoint in the anchor folder, the latest's size first: the latest and the history.
fn read_published(
    dir: &Path,
    log: &NoteVerifier,
    problems: &mut Problems,
) -> anyhow::Result<(Option<u64>, Vec<Published>)> {
    let mut out = vec![];
    let mut latest = None;
    let mut files = vec![dir.join(CHECKPOINT_FILE)];
    if let Ok(rd) = std::fs::read_dir(dir.join(HISTORY_DIR)) {
        let mut h: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_none()).collect();
        h.sort();
        files.extend(h);
    }
    for (i, f) in files.into_iter().enumerate() {
        let text = match std::fs::read_to_string(&f) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        match Checkpoint::open(&text, log) {
            Ok((cp, _)) => {
                if i == 0 {
                    latest = Some(cp.size);
                }
                out.push(Published { file: f, cp });
            }
            Err(e) => problems.add(format!("{}: {e}", f.display())),
        }
    }
    Ok((latest, out))
}

/// Check the log: every row against the tree's stored hashes and its signature, the HMAC chain of rows from before the
/// tree, and the checkpoints and tiles published in `anchors`, if given. Returns the report's lines and whether it's
/// intact.
/// What's wrong with a node's statement in `e`, if anything: a statement entry must carry the node's signed statement,
/// signed by a sign key the node had (by the actor's kid), for this log, and its own fields must say what the node
/// signed, so the control plane can't attach a node's signature to words of its own.
fn statement_problem(e: &AuditEntry, log: &str, keys: &HashMap<(String, String, String), String>) -> Option<String> {
    use fleetlayer_secrets::workload as wl;
    let is_statement = e.decision == crate::node_statements::DECISION;
    let a = match (&e.actor, is_statement) {
        (None, false) => return None,
        (None, true) => return Some("a node's statement entry without the node's signed statement".into()),
        (Some(a), _) if a.alg != "EdDSA" => return Some(format!("its actor's signature is {}, not a node's", a.alg)),
        (Some(_), false) => return Some("a node's signed statement on an entry that isn't a statement".into()),
        (Some(a), true) => a,
    };
    let Some(key) = keys.get(&(e.tenant.clone(), e.subject.clone(), a.kid.clone())) else {
        return Some(format!("signed by key {} of node {}, which isn't on record", a.kid, e.subject));
    };
    let s = match wl::public_key(key).and_then(|k| wl::verify_statement(&a.signed, &k)) {
        Ok(s) => s,
        Err(why) => return Some(format!("node {}'s statement doesn't check out: {why}", e.subject)),
    };
    if s.log != log || s.node != e.subject || s.verb != e.verb || s.target != e.target || s.detail != e.reason {
        return Some(format!("its fields don't say what node {} signed", e.subject));
    }
    None
}

pub async fn verify(audit: &Audit, db: &Db, anchors: Option<&Path>) -> anyhow::Result<(Vec<String>, bool)> {
    let log = audit.verifier();
    let mut problems = Problems::default();
    let (latest_published, published) = match anchors {
        Some(dir) => read_published(dir, &log, &mut problems)?,
        None => (None, vec![]),
    };
    let wanted: BTreeSet<u64> = published.iter().map(|p| p.cp.size).collect();
    let mut roots: HashMap<u64, Hash> = HashMap::new();

    // Rows from before the tree have no hashes until the control plane has sealed the log once: their chain covers
    // them until then.
    let built = leaves_for(hash_count(db).await?).unwrap_or(0);
    let mut frontier = Frontier::new();
    let (mut legacy_rows, mut legacy_prev, mut in_legacy) = (0u64, LEGACY_GENESIS.to_string(), true);
    let mut signed = 0u64;
    // Every sign key nodes have had, for their statements: (tenant, node, kid) → key.
    let node_keys: HashMap<(String, String, String), String> =
        sqlx::query("SELECT tenant, node, kid, key FROM node_sign_keys")
            .fetch_all(db)
            .await?
            .into_iter()
            .map(|r| ((r.get(0), r.get(1), r.get(2)), r.get(3)))
            .collect();
    loop {
        let page = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {ROW_COLUMNS}, legacy_prev_hash, legacy_hash FROM audit_log WHERE seq > ? ORDER BY seq LIMIT ?"
        )))
        .bind(frontier.size() as i64)
        .bind(PAGE)
        .fetch_all(db)
        .await?;
        let Some(last) = page.last() else { break };
        let from = tree::stored_count(frontier.size());
        let to = tree::stored_count(last.get::<i64, _>("seq") as u64);
        let stored: HashMap<u64, Vec<u8>> =
            sqlx::query("SELECT idx, hash FROM audit_hashes WHERE idx >= ? AND idx < ?")
                .bind(from as i64)
                .bind(to as i64)
                .fetch_all(db)
                .await?
                .into_iter()
                .map(|r| (r.get::<i64, _>(0) as u64, r.get::<Vec<u8>, _>(1)))
                .collect();
        for r in &page {
            let seq: i64 = r.get("seq");
            if seq as u64 != frontier.size() + 1 {
                problems.add(format!("row {seq}: rows {}..{} are missing", frontier.size() + 1, seq - 1));
                // Go on as if they were there, so later rows are still checked against their own hashes.
                while frontier.size() + 1 < seq as u64 {
                    frontier.push([0; 32]);
                }
            }
            let entry = row_entry(r).unwrap_or_else(|why| {
                problems.add(format!("row {seq}: {why}"));
                empty_entry()
            });
            if let Some(why) = statement_problem(&entry, &log.name, &node_keys) {
                problems.add(format!("row {seq}: {why}"));
            }
            // The HMAC chain of rows from before the tree: they come first, one after another.
            match (r.get::<Option<String>, _>("legacy_prev_hash"), r.get::<Option<String>, _>("legacy_hash")) {
                (Some(prev), Some(hash)) => {
                    legacy_rows += 1;
                    if !in_legacy {
                        problems.add(format!("row {seq}: an HMAC-chained row after the tree began"));
                    }
                    if prev != legacy_prev {
                        problems.add(format!("row {seq}: its previous hash doesn't match row {}'s hash", seq - 1));
                    }
                    if audit.legacy_hash(seq, &entry, &prev) != hash {
                        problems.add(format!(
                            "row {seq}: its content doesn't match its HMAC (changed, or a different key)"
                        ));
                    }
                    legacy_prev = hash;
                }
                (None, None) => in_legacy = false,
                _ => problems.add(format!("row {seq}: its HMAC columns are only partly set")),
            }
            let first = tree::stored_count(frontier.size());
            let unbuilt = in_legacy && frontier.size() >= built;
            let new = frontier.push(entry.leaf());
            for (k, h) in new.iter().enumerate().filter(|_| !unbuilt) {
                let idx = first + k as u64;
                match stored.get(&idx) {
                    Some(s) if s.as_slice() == h.as_slice() => {}
                    Some(_) if k == 0 => problems
                        .add(format!("row {seq}: its content doesn't match the tree (changed after it was written)")),
                    Some(_) => problems.add(format!("row {seq}: the tree's hash {idx} has been changed")),
                    None => problems.add(format!("row {seq}: the tree's hash {idx} is missing")),
                }
            }
            let root = frontier.root();
            match r.get::<Option<Vec<u8>>, _>("sig") {
                Some(sig) => {
                    signed += 1;
                    if !audit.checkpoint_of(frontier.size(), root).note(&log, &sig).verified_by(&log) {
                        problems.add(format!(
                            "row {seq}: its signature doesn't match the log up to it (a row up to here changed, or another key)"
                        ));
                    }
                }
                // Only rows from before the tree have none.
                None if in_legacy => {}
                None => problems.add(format!("row {seq}: it isn't signed")),
            }
            if wanted.contains(&frontier.size()) {
                roots.insert(frontier.size(), root);
            }
        }
    }
    let rows = frontier.size();
    let all: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_log").fetch_one(db).await?;
    if all as u64 > rows {
        problems.add(format!("{} rows are outside the log's positions 1..{rows}", all as u64 - rows));
    }
    let extra = hash_count(db).await?.saturating_sub(tree::stored_count(rows));
    if extra > 0 {
        problems.add(format!("the tree has {extra} hashes past the last row: rows were removed from the end"));
    }

    let mut report = vec![format!(
        "Audit log: {rows} rows checked against the Merkle tree, {signed} signatures by {log} ({})",
        if audit.keyed() {
            "the key comes from the audit key file"
        } else {
            "no key file: a public key, so someone able to edit the database could sign again"
        }
    )];
    if legacy_rows > 0 {
        report.push(format!(
            "Rows from before the tree: {legacy_rows}, their chain {}",
            if audit.keyed() { "HMAC recomputed with the key" } else { "recomputed with plain SHA-256 (no key)" }
        ));
    }
    if rows > 0 && signed == 0 {
        report.push(format!("rows 1..{rows} aren't signed yet"));
    }
    match anchors {
        Some(dir) => {
            for p in &published {
                match roots.get(&p.cp.size) {
                    None => problems.add(format!(
                        "{}: covers {} rows but there are {rows}: rows were removed",
                        p.file.display(),
                        p.cp.size
                    )),
                    Some(root) if *root != p.cp.root => {
                        problems.add(format!("{}: the rows it covers have changed since", p.file.display()))
                    }
                    Some(_) => {}
                }
            }
            let mut tiles_checked = 0usize;
            let mut seen = BTreeSet::new();
            for size in wanted.iter().filter(|&&s| s <= rows) {
                for tile in tiles::tiles(*size) {
                    if !seen.insert((tile.level, tile.index, tile.width)) {
                        continue;
                    }
                    let path = dir.join(tile.path());
                    let Ok(data) = std::fs::read(&path) else {
                        // A history checkpoint's partial tiles are removed once a wider one is written; full tiles
                        // and the latest checkpoint's stay.
                        if tile.full() || Some(*size) == latest_published {
                            problems.add(format!("{}: is missing", path.display()));
                        }
                        continue;
                    };
                    tiles_checked += 1;
                    if tile_data(db, &tile).await.ok().as_deref() != Some(data.as_slice()) {
                        problems.add(format!("{}: doesn't match the tree", path.display()));
                    }
                }
            }
            match latest_published {
                Some(size) => {
                    report.push(format!(
                        "Published: a checkpoint of {size} rows; {} checkpoints and {tiles_checked} tiles checked",
                        published.len()
                    ));
                    if rows > size {
                        report.push(format!(
                            "rows {}..{rows} were written after the published checkpoint and aren't published yet",
                            size + 1
                        ));
                    }
                }
                None => {
                    report.push("Published: nothing yet".into());
                    if rows > 0 {
                        report.push(format!("rows 1..{rows} aren't published yet"));
                    }
                }
            }
        }
        None => report.push("No anchor folder given: removing the newest rows can't be detected.".into()),
    }
    let ok = problems.listed.is_empty();
    report.extend(problems.listed);
    if problems.more > 0 {
        report.push(format!("{} more problems", problems.more));
    }
    report.push(if ok { "Result: OK".into() } else { "Result: FAILED".into() });
    Ok((report, ok))
}

/// Append the entries commands queued in `audit_outbox` (membership changes made with `fleetlayer-control`), oldest
/// first. Returns how many.
pub async fn drain_outbox(audit: &Audit, db: &Db) -> anyhow::Result<usize> {
    let rows = sqlx::query(
        "SELECT id, tenant, at, decision, subject, verb, target, reason FROM audit_outbox ORDER BY id LIMIT 500",
    )
    .fetch_all(db)
    .await?;
    for r in &rows {
        let at = jiff::Timestamp::from_millisecond(r.get::<i64, _>(2)).map(|t| t.to_string()).unwrap_or_default();
        let reason: String = r.get(7);
        let e = Entry {
            decision: r.get(3),
            subject: r.get(4),
            verb: r.get(5),
            target: r.get(6),
            reason: if reason.is_empty() { format!("made {at}") } else { format!("{reason} (made {at})") },
        };
        audit.write(db, &r.get::<String, _>(1), &e, 1).await?;
        sqlx::query("DELETE FROM audit_outbox WHERE id = ?").bind(r.get::<i64, _>(0)).execute(db).await?;
    }
    Ok(rows.len())
}

/// Seal the log when the control plane starts; then append queued membership changes and counted denials every 30
/// seconds, and publish the latest checkpoint every minute the log grew, when a folder is given.
pub async fn run(app: std::sync::Arc<crate::App>, anchors: Option<PathBuf>) {
    if let Err(e) = app.audit.seal(&app.db).await {
        tracing::error!("audit: sealing the log: {e}");
        app.audit.failed(format!("the audit log couldn't be sealed: {e}"));
    }
    let mut tick = tokio::time::interval(Duration::from_secs(30));
    let mut last_publish = std::time::Instant::now() - PUBLISH_EVERY;
    loop {
        tick.tick().await;
        if let Err(e) = drain_outbox(&app.audit, &app.db).await {
            tracing::error!("audit: appending queued membership changes: {e}");
        }
        if let Err(e) = app.audit.flush(&app.db).await {
            tracing::error!("audit: writing counted denials: {e}");
        }
        if let Some(dir) = &anchors
            && last_publish.elapsed() >= PUBLISH_EVERY
        {
            last_publish = std::time::Instant::now();
            match app.audit.publish(&app.db, dir).await {
                Ok(Some(size)) => tracing::info!(size, dir = %dir.display(), "audit checkpoint published"),
                Ok(None) => {}
                Err(e) => {
                    tracing::error!("audit: publishing the checkpoint: {e}");
                    app.audit.failed(format!("the audit checkpoint couldn't be published: {e}"));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_statement_row_must_say_what_its_node_signed() {
        use fleetlayer_secrets::workload::{NodeKey, Statement};
        let key = NodeKey::from_seed([4; 32]);
        let s = Statement {
            log: "L".into(),
            node: "build".into(),
            seq: 1,
            at: 1,
            verb: "run".into(),
            target: "command:x".into(),
            detail: "d".into(),
        };
        let kid = crate::node_statements::kid(&key.public()).unwrap();
        let keys = HashMap::from([(("t".to_string(), "build".to_string(), kid.clone()), key.public())]);
        let e = AuditEntry {
            tenant: "t".into(),
            at: 1,
            decision: crate::node_statements::DECISION.into(),
            subject: "build".into(),
            verb: "run".into(),
            target: "command:x".into(),
            reason: "d".into(),
            count: 1,
            actor: Some(Actor { alg: "EdDSA".into(), kid, signed: key.sign_statement(&s) }),
        };
        assert_eq!(statement_problem(&e, "L", &keys), None);
        assert!(statement_problem(&e, "another log", &keys).is_some());
        let mut changed = e.clone();
        changed.target = "command:other".into();
        assert!(statement_problem(&changed, "L", &keys).is_some());
        let mut unsigned = e.clone();
        unsigned.actor = None;
        assert!(statement_problem(&unsigned, "L", &keys).is_some());
        let mut unknown = e.clone();
        unknown.actor.as_mut().unwrap().kid = "nobody".into();
        assert!(statement_problem(&unknown, "L", &keys).unwrap().contains("isn't on record"));
        let mut not_statement = e.clone();
        not_statement.decision = "allowed".into();
        assert!(statement_problem(&not_statement, "L", &keys).is_some());
    }

    use super::*;

    fn e(decision: &str, target: &str) -> Entry {
        Entry {
            decision: decision.into(),
            subject: "a@x".into(),
            verb: "message".into(),
            target: target.into(),
            reason: "r".into(),
        }
    }

    async fn drop_triggers(db: &Db, names: &[&str]) {
        for t in names {
            sqlx::query(sqlx::AssertSqlSafe(format!("DROP TRIGGER {t}"))).execute(db).await.unwrap();
        }
    }

    /// Rows the HMAC chain wrote keep it, checked by `verify`, become the tree's first leaves, and are signed by the
    /// control plane's sealing row; a membership change queued across the people migration still lands.
    #[tokio::test]
    async fn rows_from_before_the_tree_keep_their_chain_and_get_sealed() {
        use sqlx::migrate::Migrator;
        let db = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        let all = sqlx::migrate!("./migrations");
        let mut early = Migrator::new(std::path::Path::new("./migrations")).await.unwrap();
        early.migrations = all.migrations.iter().filter(|m| m.version < 93).cloned().collect::<Vec<_>>().into();
        early.run(&db).await.unwrap();
        let a = Audit::new(Some(b"a key of at least thirty-two characters".to_vec()));
        let mut prev = LEGACY_GENESIS.to_string();
        for i in 1..=3i64 {
            let entry = AuditEntry {
                tenant: "default".into(),
                at: 1000 + i,
                decision: "allowed".into(),
                subject: "a@x".into(),
                verb: "message".into(),
                target: format!("b{i}@y"),
                reason: "r".into(),
                count: 1,
                actor: None,
            };
            let hash = a.legacy_hash(i, &entry, &prev);
            sqlx::query(
                "INSERT INTO audit_log (tenant, seq, at, decision, subject, verb, target, reason, count, prev_hash, hash)
                 VALUES ('default', ?, ?, 'allowed', 'a@x', 'message', ?, 'r', 1, ?, ?)",
            )
            .bind(i)
            .bind(entry.at)
            .bind(&entry.target)
            .bind(&prev)
            .bind(&hash)
            .execute(&db)
            .await
            .unwrap();
            prev = hash;
        }
        all.run(&db).await.unwrap();
        let (report, ok) = verify(&a, &db, None).await.unwrap();
        assert!(ok, "{report:?}");
        assert!(report.iter().any(|l| l == "rows 1..3 aren't signed yet"), "{report:?}");
        a.seal(&db).await.unwrap();
        crate::people::team_add(&db, "default", "family", None, "admin").await.unwrap();
        assert_eq!(drain_outbox(&a, &db).await.unwrap(), 1);
        a.record(&db, "default", e("allowed", "c@y")).await.unwrap();
        let (report, ok) = verify(&a, &db, None).await.unwrap();
        assert!(ok, "{report:?}");
        assert!(report[0].contains("6 rows checked") && report[0].contains("3 signatures"), "{report:?}");
        assert!(report.iter().any(|l| l == "Rows from before the tree: 3, their chain HMAC recomputed with the key"));
        let reason: String =
            sqlx::query_scalar("SELECT reason FROM audit_log WHERE seq = 4").fetch_one(&db).await.unwrap();
        assert!(reason.contains("Merkle tree from here on"), "{reason}");
        a.seal(&db).await.unwrap();
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_log").fetch_one(&db).await.unwrap();
        assert_eq!(n, 6, "sealing again adds nothing");

        // An old row changed is caught by its chain and by the signatures after it.
        drop_triggers(&db, &["audit_log_no_update"]).await;
        sqlx::query("UPDATE audit_log SET target = 'evil@y' WHERE seq = 2").execute(&db).await.unwrap();
        let (report, ok) = verify(&a, &db, None).await.unwrap();
        assert!(!ok);
        assert!(report.iter().any(|l| l.starts_with("row 2: its content doesn't match its HMAC")), "{report:?}");
        assert!(report.iter().any(|l| l.starts_with("row 4: its signature doesn't match")), "{report:?}");
    }

    #[tokio::test]
    async fn the_tree_matches_a_reference_and_catches_edits() {
        let db = crate::db::open_memory().await.unwrap();
        let a = Audit::new(Some(b"secret".to_vec()));
        for i in 0..5 {
            a.record(&db, "default", e("allowed", &format!("b{i}@y"))).await.unwrap();
        }
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!("SELECT {ROW_COLUMNS} FROM audit_log ORDER BY seq")))
            .fetch_all(&db)
            .await
            .unwrap();
        let mut reference = fleetlayer_tlog::MemoryTree::new();
        for r in &rows {
            reference.push(&row_entry(r).unwrap().encode());
        }
        for size in 1..=5u64 {
            let note = a.checkpoint(&db, size).await.unwrap().expect("every row signs a checkpoint");
            let (cp, _) = Checkpoint::open(&note, &a.verifier()).unwrap();
            assert_eq!((cp.size, cp.root), (size, reference.root(size).unwrap()));
        }
        let latest = a.latest_checkpoint(&db).await.unwrap().unwrap();
        let (cp, _) = Checkpoint::open(&latest, &a.verifier()).unwrap();
        assert_eq!(cp.size, 5);
        let proof = a.inclusion_proof(&db, 2, 5).await.unwrap();
        tree::verify_inclusion(2, 5, &row_entry(&rows[2]).unwrap().leaf(), &proof, &cp.root).unwrap();
        let old = Checkpoint::open(&a.checkpoint(&db, 3).await.unwrap().unwrap(), &a.verifier()).unwrap().0;
        let c = a.consistency_proof(&db, 3, 5).await.unwrap();
        tree::verify_consistency(3, 5, &old.root, &cp.root, &c).unwrap();

        let (report, ok) = verify(&a, &db, None).await.unwrap();
        assert!(ok, "{report:?}");
        assert!(report[0].contains("5 rows checked") && report[0].contains("audit key file"), "{report:?}");
        // The triggers refuse changes through SQL.
        assert!(sqlx::query("UPDATE audit_log SET target = 'evil' WHERE seq = 3").execute(&db).await.is_err());
        assert!(sqlx::query("DELETE FROM audit_log WHERE seq = 3").execute(&db).await.is_err());
        assert!(sqlx::query("DELETE FROM audit_hashes WHERE idx = 0").execute(&db).await.is_err());
        assert!(sqlx::query("INSERT INTO audit_log (seq, at, decision, subject, verb, target, reason) VALUES (0, 0, 'allowed', 'a', 'b', 'c', 'd')")
            .execute(&db)
            .await
            .is_err(), "no row outside the log's positions");
        // Someone editing the file itself (here: dropping the trigger first) is caught by the tree and the signatures.
        drop_triggers(&db, &["audit_log_no_update"]).await;
        sqlx::query("UPDATE audit_log SET target = 'evil@y' WHERE seq = 3").execute(&db).await.unwrap();
        let (report, ok) = verify(&a, &db, None).await.unwrap();
        assert!(!ok);
        assert!(report.iter().any(|l| l.starts_with("row 3: its content doesn't match the tree")), "{report:?}");
        // An actor's statement set without its algorithm and key ID is caught too.
        sqlx::query("UPDATE audit_log SET target = 'b2@y', actor_signed = X'00' WHERE seq = 3")
            .execute(&db)
            .await
            .unwrap();
        let (report, ok) = verify(&a, &db, None).await.unwrap();
        assert!(!ok && report.iter().any(|l| l == "row 3: its actor's columns are only partly set"), "{report:?}");
        // A different key doesn't verify the signatures.
        let (report, ok) = verify(&Audit::new(Some(b"other".to_vec())), &db, None).await.unwrap();
        assert!(!ok && report.iter().any(|l| l.starts_with("row 1: its signature doesn't match")), "{report:?}");
    }

    /// The attack the first version missed: change a row, rebuild every hash, and let the control plane go on writing.
    /// The signatures of the rows after it still catch it, and the control plane says it's degraded.
    #[tokio::test]
    async fn rewriting_the_tree_too_is_caught_by_the_signatures_after_it() {
        let db = crate::db::open_memory().await.unwrap();
        let a = Audit::new(Some(b"secret".to_vec()));
        for i in 0..4 {
            a.record(&db, "default", e("allowed", &format!("b{i}@y"))).await.unwrap();
        }
        drop_triggers(&db, &["audit_log_no_update", "audit_hashes_no_delete"]).await;
        sqlx::query("UPDATE audit_log SET target = 'evil@y' WHERE seq = 2").execute(&db).await.unwrap();
        sqlx::query("DELETE FROM audit_hashes").execute(&db).await.unwrap();
        a.seal(&db).await.unwrap();
        assert_eq!(a.degraded(), None);
        a.record(&db, "default", e("allowed", "next@y")).await.unwrap();
        assert!(a.degraded().is_some_and(|w| w.contains("doesn't match what row 4 signed")), "{:?}", a.degraded());
        let (report, ok) = verify(&a, &db, None).await.unwrap();
        assert!(!ok);
        for row in 2..=4 {
            assert!(
                report.iter().any(|l| l.starts_with(&format!("row {row}: its signature doesn't match"))),
                "{report:?}"
            );
        }
        assert!(!report.iter().any(|l| l.starts_with("row 5:")), "the newest row signed what it found: {report:?}");
        // The evidence is in the log itself, signed, and stops publishing.
        let (decision, reason): (String, String) =
            sqlx::query_as("SELECT decision, reason FROM audit_log WHERE seq = 6").fetch_one(&db).await.unwrap();
        assert_eq!(decision, MISMATCH);
        assert!(reason.contains("row 4 signed"), "{reason}");
        let dir = tempfile::tempdir().unwrap();
        let err = a.publish(&db, dir.path()).await.unwrap_err().to_string();
        assert!(err.starts_with("row 6 says the stored tree was changed"), "{err}");
    }

    #[tokio::test]
    async fn repeated_denials_become_one_counted_row_and_the_published_checkpoint_pins_the_log() {
        let db = crate::db::open_memory().await.unwrap();
        let a = Audit::new(None);
        for _ in 0..10 {
            a.record(&db, "default", e("denied", "c@z")).await.unwrap();
        }
        let n: i64 = sqlx::query("SELECT COUNT(*) FROM audit_log").fetch_one(&db).await.unwrap().get(0);
        assert_eq!(n, 1, "the first is written at once, the rest counted");
        // Pretend the minute is up.
        a.repeats.lock().await.values_mut().for_each(|r| r.0 -= REPEAT_WINDOW_MS);
        a.flush(&db).await.unwrap();
        let r = sqlx::query("SELECT count, reason FROM audit_log WHERE seq = 2").fetch_one(&db).await.unwrap();
        assert_eq!((r.get::<i64, _>(0), r.get::<String, _>(1)), (9, "r (repeated)".to_string()));

        let dir = tempfile::tempdir().unwrap();
        assert_eq!(a.publish(&db, dir.path()).await.unwrap(), Some(2));
        assert!(dir.path().join("tile/0/000.p/2").exists());
        assert!(dir.path().join("checkpoints/2").exists(), "the first checkpoint goes into the history");
        assert_eq!(a.publish(&db, dir.path()).await.unwrap(), None, "already published");
        a.record(&db, "default", e("allowed", "d@z")).await.unwrap();
        let (report, ok) = verify(&a, &db, Some(dir.path())).await.unwrap();
        assert!(ok, "{report:?}");
        assert!(
            report
                .iter()
                .any(|l| l == "rows 3..3 were written after the published checkpoint and aren't published yet"),
            "{report:?}"
        );
        assert!(
            report.iter().any(|l| l == "Published: a checkpoint of 2 rows; 2 checkpoints and 1 tiles checked"),
            "{report:?}"
        );
        assert!(report[0].contains("no key file"));
        assert_eq!(a.publish(&db, dir.path()).await.unwrap(), Some(3));
        assert!(dir.path().join("tile/0/000.p/3").exists() && !dir.path().join("tile/0/000.p/2").exists());
        assert!(!dir.path().join("checkpoints/3").exists(), "the history takes one an hour");

        // Row 1 changed and the tree rebuilt over it: the control plane signs on, but won't publish a tree that no
        // longer holds the published one, and verify names the published checkpoints.
        drop_triggers(&db, &["audit_log_no_update", "audit_log_no_delete", "audit_hashes_no_delete"]).await;
        sqlx::query("UPDATE audit_log SET target = 'evil@z' WHERE seq = 1").execute(&db).await.unwrap();
        sqlx::query("DELETE FROM audit_hashes").execute(&db).await.unwrap();
        a.record(&db, "default", e("allowed", "e@z")).await.unwrap();
        let err = a.publish(&db, dir.path()).await.unwrap_err().to_string();
        assert!(err.contains("says the stored tree was changed"), "{err}");
        let (report, ok) = verify(&a, &db, Some(dir.path())).await.unwrap();
        assert!(
            !ok && report.iter().any(|l| l.ends_with("checkpoints/2: the rows it covers have changed since")),
            "{report:?}"
        );

        // The newest rows removed: the published checkpoint still covers them, and a smaller tree never replaces it.
        sqlx::query("DELETE FROM audit_log WHERE seq >= 2").execute(&db).await.unwrap();
        sqlx::query("DELETE FROM audit_hashes WHERE idx >= 1").execute(&db).await.unwrap();
        assert!(a.publish(&db, dir.path()).await.is_err());
        let (report, ok) = verify(&a, &db, Some(dir.path())).await.unwrap();
        assert!(
            !ok && report.iter().any(|l| l.ends_with("checkpoint: covers 3 rows but there are 1: rows were removed")),
            "{report:?}"
        );
    }

    /// Two pools on one file: `a` (the server's) and `b`, whose statements give up at once when `a` holds the lock.
    async fn two_pools() -> (tempfile::TempDir, Db, Db) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("control.db");
        let a = crate::db::open(&path).await.unwrap();
        let opts = sqlx::sqlite::SqliteConnectOptions::new().filename(&path).busy_timeout(Duration::ZERO);
        let b = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect_with(opts).await.unwrap();
        (dir, a, b)
    }

    fn entry() -> Entry {
        Entry {
            decision: "allowed".into(),
            subject: "a@laptop".into(),
            verb: "message".into(),
            target: "b@server".into(),
            reason: "test".into(),
        }
    }

    #[tokio::test]
    async fn a_write_that_finds_the_database_locked_is_tried_again() {
        let (_dir, a, b) = two_pools().await;
        let mut lock = a.acquire().await.unwrap();
        sqlx::query("BEGIN IMMEDIATE").execute(&mut *lock).await.unwrap();
        let release = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(400)).await;
            sqlx::query("COMMIT").execute(&mut *lock).await.unwrap();
        });
        let audit = Audit::new(None);
        audit.write(&b, "default", &entry(), 1).await.expect("written once the lock is released");
        release.await.unwrap();
        assert_eq!(audit.degraded(), None);
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_log").fetch_one(&a).await.unwrap();
        assert_eq!(n, 1);
    }

    #[tokio::test]
    async fn a_write_that_keeps_failing_marks_the_log_degraded() {
        let (_dir, a, b) = two_pools().await;
        let mut lock = a.acquire().await.unwrap();
        sqlx::query("BEGIN IMMEDIATE").execute(&mut *lock).await.unwrap();
        let audit = Audit::new(None);
        let started = std::time::Instant::now();
        let e = audit.write(&b, "default", &entry(), 1).await.unwrap_err();
        assert!(crate::db::is_busy(&e), "{e}");
        assert!(started.elapsed() >= Duration::from_millis(1200), "tried three times: {:?}", started.elapsed());
        let why = audit.degraded().expect("degraded");
        assert!(why.starts_with("the audit log can't be written"), "{why}");
        sqlx::query("ROLLBACK").execute(&mut *lock).await.unwrap();
    }
}
