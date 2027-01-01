//! What the control plane's transparency logs share: an append-only Merkle tree (RFC 6962 hashing,
//! `fleetlayer-tlog`) kept in three tables, each row signing the checkpoint of the tree as it left it, witnesses that
//! cosign those checkpoints, and the checkpoint and tiles published to an anchor folder.
//!
//! A log's tables, named in its [`Tables`]:
//!
//! - `rows`: one row per leaf, at position `seq` (1, 2, …; leaf `seq - 1`), with `sig`, the log key's signature on the
//!   checkpoint of the tree as that row left it (NULL only for rows from before a log was a tree).
//! - `hashes`: the tree's hashes (`idx`, `hash`), stored in the order they become known, so a proof takes O(log n)
//!   lookups.
//! - `cosignatures`: the witnesses' cosignatures (`size`, `cosigner`, `key_id`, `sig`, `at`).
//!
//! What a leaf holds and what else goes into a row is the log's own business: it appends a leaf with
//! [`Log::append_leaf`] inside its own transaction, then writes its row with the signature it returned.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use fleetlayer_tlog::cosign::{self, Cosigner};
use fleetlayer_tlog::note::NoteSignature;
use fleetlayer_tlog::tiles::{self, Tile};
use fleetlayer_tlog::tree::{self, Hash};
use fleetlayer_tlog::{Checkpoint, Frontier, Note, NoteSigner, NoteVerifier};
use sqlx::Row;

use crate::db::{Db, now_ms};

/// How long `/healthz` reports degraded after a write failed.
pub const DEGRADED_FOR: Duration = Duration::from_secs(300);
/// How often a checkpoint is added to the published history.
const HISTORY_EVERY: Duration = Duration::from_secs(3600);
/// Rows read at a time when the whole log is walked.
pub const PAGE: i64 = 2000;
/// The published checkpoint's file in the anchor folder (C2SP tlog-tiles).
pub const CHECKPOINT_FILE: &str = "checkpoint";
/// The anchor folder's history of checkpoints, one file per size, never overwritten.
pub const HISTORY_DIR: &str = "checkpoints";
/// How long a witness may stay behind the log before the control plane reports itself degraded.
pub const WITNESS_LAG: Duration = Duration::from_secs(900);
/// How long a witness has to answer.
const WITNESS_TIMEOUT: Duration = Duration::from_secs(20);
/// The most of a witness's answer the control plane reads: cosignature lines are short.
pub(crate) const WITNESS_ANSWER_MAX: usize = 16 * 1024;

/// The tables a log keeps its rows, its tree's hashes and its witnesses' cosignatures in. Names are fixed in the code,
/// never taken from input: they go into SQL as they are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tables {
    pub rows: &'static str,
    pub hashes: &'static str,
    pub cosignatures: &'static str,
}

/// The audit log's tables.
pub const AUDIT: Tables = Tables { rows: "audit_log", hashes: "audit_hashes", cosignatures: "audit_cosignatures" };

/// A log's signing key: derived from `domain` and the secret `key` (or `unkeyed`, public, when there's none). Its
/// name, the checkpoints' origin, is `origin_prefix` and a digest of its public key, so two logs never share one.
pub fn log_signer(domain: &[u8], origin_prefix: &str, unkeyed: &[u8], key: Option<&[u8]>) -> NoteSigner {
    fleetlayer_tlog::note::derived_signer(domain, origin_prefix, key.unwrap_or(unkeyed))
}

/// The client for witnesses: a timeout, and no redirects (a witness mustn't send the plane elsewhere).
pub fn witness_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(WITNESS_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_default()
}

/// Read at most [`WITNESS_ANSWER_MAX`] bytes of `r`.
async fn read_capped(mut r: reqwest::Response) -> anyhow::Result<String> {
    let mut body = Vec::new();
    while let Some(chunk) = r.chunk().await? {
        anyhow::ensure!(
            body.len() + chunk.len() <= WITNESS_ANSWER_MAX,
            "its answer is larger than {WITNESS_ANSWER_MAX} bytes"
        );
        body.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&body).into_owned())
}

/// A witness that cosigns the log's checkpoints (`audit_witnesses`): its submission prefix (`<url>/add-checkpoint`)
/// and its cosignature key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Witness {
    pub url: String,
    pub key: Cosigner,
}

impl Witness {
    /// Its name and key ID: two keys of one witness (a rotation) are tracked apart.
    fn state_key(&self) -> String {
        format!("{}+{:08x}", self.key.name, self.key.id)
    }
}

/// How a witness is doing, while the control plane runs.
#[derive(Debug, Default)]
pub(crate) struct WitnessState {
    /// The size the witness said it last cosigned (a 409), when this log has no cosignature of its own for it. Used only
    /// to say where to prove from, never to count the witness as caught up.
    told: Option<u64>,
    /// Since when it has been behind the log, while it is.
    pub(crate) behind_since: Option<std::time::Instant>,
    /// Why the last submission failed.
    pub(crate) error: Option<String>,
}

/// How many leaves the stored hashes cover: the n with `stored_count(n)` hashes.
pub fn leaves_for(hashes: u64) -> Option<u64> {
    // stored_count grows by at least one a leaf, so n ≤ hashes.
    let (mut lo, mut hi) = (0u64, hashes);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if tree::stored_count(mid) <= hashes { lo = mid } else { hi = mid - 1 }
    }
    (tree::stored_count(lo) == hashes).then_some(lo)
}

/// A leaf [`Log::append_leaf`] added: its index (its row's `seq` is one more), the signature its row keeps, and the
/// row whose signature the stored tree no longer matched, if it didn't.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Appended {
    pub index: u64,
    pub sig: Vec<u8>,
    pub mismatch: Option<u64>,
}

/// One transparency log: its tables, its key, where it's published and who witnesses it.
pub struct Log {
    /// What its messages call it (`audit`: "the audit log", "audit row 3", `audit verify`).
    name: &'static str,
    pub(crate) tables: Tables,
    signer: NoteSigner,
    /// Where checkpoints and tiles are published.
    anchors: Option<PathBuf>,
    witnesses: Vec<Witness>,
    pub(crate) witness_state: std::sync::Mutex<HashMap<String, WitnessState>>,
    /// The last time something about the log failed, and why: `/healthz` reports degraded for a while after.
    failed: std::sync::Mutex<Option<(std::time::Instant, String)>>,
}

impl Log {
    pub fn new(name: &'static str, tables: Tables, signer: NoteSigner) -> Log {
        Log {
            name,
            tables,
            signer,
            anchors: None,
            witnesses: vec![],
            witness_state: Default::default(),
            failed: Default::default(),
        }
    }

    pub fn with_anchors(mut self, dir: Option<PathBuf>) -> Log {
        self.anchors = dir;
        self
    }

    pub fn with_witnesses(mut self, witnesses: Vec<Witness>) -> Log {
        self.witnesses = witnesses;
        self
    }

    pub fn tables(&self) -> Tables {
        self.tables
    }

    pub fn witnesses(&self) -> &[Witness] {
        &self.witnesses
    }

    pub fn anchors(&self) -> Option<&Path> {
        self.anchors.as_deref()
    }

    /// The key that checks this log's checkpoints, written `<name>+<id>+<key>`.
    pub fn verifier(&self) -> NoteVerifier {
        self.signer.verifier()
    }

    /// Why the log is failing, if something failed within the last [`DEGRADED_FOR`].
    pub fn degraded(&self) -> Option<String> {
        let failed = self.failed.lock().unwrap_or_else(|e| e.into_inner());
        failed.as_ref().filter(|(at, _)| at.elapsed() < DEGRADED_FOR).map(|(_, why)| why.clone())
    }

    /// Say the log is failing, and why, for [`Self::degraded`].
    pub fn failed(&self, why: String) {
        *self.failed.lock().unwrap_or_else(|e| e.into_inner()) = Some((std::time::Instant::now(), why));
    }

    /// The checkpoint of a tree of `size` leaves and `root`, by this log.
    pub fn checkpoint_of(&self, size: u64, root: Hash) -> Checkpoint {
        Checkpoint { origin: self.signer.name.clone(), size, root, extensions: vec![] }
    }

    fn to_hash(&self, b: Vec<u8>) -> anyhow::Result<Hash> {
        Hash::try_from(b).map_err(|_| anyhow::anyhow!("a stored {} hash isn't 32 bytes", self.name))
    }

    /// The stored hashes at `indexes`.
    pub(crate) async fn fetch_hashes<'c, E>(&self, ex: E, indexes: &[u64]) -> anyhow::Result<HashMap<u64, Hash>>
    where
        E: sqlx::Executor<'c, Database = sqlx::Sqlite>,
    {
        if indexes.is_empty() {
            return Ok(HashMap::new());
        }
        let list = indexes.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",");
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT idx, hash FROM {} WHERE idx IN ({list})",
            self.tables.hashes
        )))
        .fetch_all(ex)
        .await?;
        rows.into_iter().map(|r| Ok((r.get::<i64, _>(0) as u64, self.to_hash(r.get(1))?))).collect()
    }

    /// The root of the stored tree's first `size` leaves.
    pub async fn stored_root(&self, conn: &mut sqlx::SqliteConnection, size: u64) -> anyhow::Result<Hash> {
        let need = tree::needed(|get| tree::tree_hash(size, get));
        let have = self.fetch_hashes(&mut *conn, &need).await?;
        Ok(tree::tree_hash(size, |i| have.get(&i).copied())?)
    }

    /// How many hashes the tree has stored.
    pub async fn hash_count<'c, E>(&self, ex: E) -> anyhow::Result<u64>
    where
        E: sqlx::Executor<'c, Database = sqlx::Sqlite>,
    {
        let n: Option<i64> =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT MAX(idx) + 1 FROM {}", self.tables.hashes)))
                .fetch_one(ex)
                .await?;
        Ok(n.unwrap_or(0) as u64)
    }

    async fn insert_hashes(
        &self,
        conn: &mut sqlx::SqliteConnection,
        first: u64,
        hashes: &[Hash],
    ) -> anyhow::Result<()> {
        for (k, h) in hashes.iter().enumerate() {
            sqlx::query(sqlx::AssertSqlSafe(format!("INSERT INTO {} (idx, hash) VALUES (?, ?)", self.tables.hashes)))
                .bind((first + k as u64) as i64)
                .bind(h.as_slice())
                .execute(&mut *conn)
                .await?;
        }
        Ok(())
    }

    /// How many rows the log has: the newest row's `seq`.
    pub async fn rows<'c, E>(&self, ex: E) -> anyhow::Result<u64>
    where
        E: sqlx::Executor<'c, Database = sqlx::Sqlite>,
    {
        let n: Option<i64> =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT MAX(seq) FROM {}", self.tables.rows)))
                .fetch_one(ex)
                .await?;
        Ok(n.map_or(0, |n| n as u64))
    }

    /// The size of the newest signed tree: the newest signed row's `seq`, None when no row is signed.
    pub async fn signed_size<'c, E>(&self, ex: E) -> anyhow::Result<Option<u64>>
    where
        E: sqlx::Executor<'c, Database = sqlx::Sqlite>,
    {
        let n: Option<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT MAX(seq) FROM {} WHERE sig IS NOT NULL",
            self.tables.rows
        )))
        .fetch_one(ex)
        .await?;
        Ok(n.map(|n| n as u64))
    }

    /// Give the first `rows` rows their hashes in the tree, where they have none yet (rows from before the tree): each
    /// row's leaf is `leaf` of it, read with `columns` (which include `seq`).
    pub async fn catch_up<F>(
        &self,
        conn: &mut sqlx::SqliteConnection,
        rows: u64,
        columns: &str,
        leaf: F,
    ) -> anyhow::Result<()>
    where
        F: Fn(&sqlx::sqlite::SqliteRow) -> Result<Hash, String>,
    {
        let name = self.name;
        let count = self.hash_count(&mut *conn).await?;
        if count == tree::stored_count(rows) {
            return Ok(());
        }
        let Some(done) = leaves_for(count).filter(|&n| n < rows) else {
            anyhow::bail!(
                "the {name} log's tree has {count} hashes, which doesn't fit its {rows} rows: run `{name} verify`"
            );
        };
        let need = tree::needed(|get| tree::tree_hash(done, get));
        let have = self.fetch_hashes(&mut *conn, &need).await?;
        let mut frontier = Frontier::resume(done, |i| have.get(&i).copied())?;
        tracing::info!(from = done, to = rows, "{name}: building the tree's hashes for rows that have none");
        while frontier.size() < rows {
            let page = sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT {columns} FROM {} WHERE seq > ? ORDER BY seq LIMIT ?",
                self.tables.rows
            )))
            .bind(frontier.size() as i64)
            .bind(PAGE)
            .fetch_all(&mut *conn)
            .await?;
            anyhow::ensure!(!page.is_empty(), "the {name} log has fewer rows than its highest position");
            for r in &page {
                let seq: i64 = r.get("seq");
                anyhow::ensure!(seq as u64 == frontier.size() + 1, "{name} row {} is missing", frontier.size() + 1);
                let leaf = leaf(r).map_err(|e| anyhow::anyhow!("{name} row {seq}: {e}"))?;
                let first = tree::stored_count(frontier.size());
                let new = frontier.push(leaf);
                self.insert_hashes(conn, first, &new).await?;
            }
        }
        Ok(())
    }

    /// Add `leaf` to the tree, in the caller's transaction (which should hold the write lock: `BEGIN IMMEDIATE`), and
    /// sign the checkpoint of the tree it makes. The caller then writes its row at `seq` = index + 1 with the returned
    /// signature, in the same transaction. The stored hashes must cover every row already ([`Self::catch_up`]).
    ///
    /// The stored tree must still be the one the last row signed. If it isn't, someone changed the database: the log
    /// says so (degraded, and its `verify` names the rows) and the answer names the row, but the leaf is still added,
    /// since refusing every write would only help whoever did it, and the rows they changed stay caught by the
    /// signatures after them.
    pub async fn append_leaf(&self, conn: &mut sqlx::SqliteConnection, leaf: Hash) -> anyhow::Result<Appended> {
        let name = self.name;
        let last = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT seq, sig FROM {} ORDER BY seq DESC LIMIT 1",
            self.tables.rows
        )))
        .fetch_optional(&mut *conn)
        .await?;
        let index = last.as_ref().map_or(0, |r| r.get::<i64, _>(0) as u64);
        let count = self.hash_count(&mut *conn).await?;
        anyhow::ensure!(
            count == tree::stored_count(index),
            "the {name} log's tree has {count} hashes, which doesn't fit its {index} rows: run `{name} verify`"
        );
        let mut mismatch = None;
        if let Some(sig) = last.as_ref().and_then(|r| r.get::<Option<Vec<u8>>, _>(1)) {
            let root = self.stored_root(conn, index).await?;
            if !self.checkpoint_of(index, root).note(&self.verifier(), &sig).verified_by(&self.verifier()) {
                tracing::error!("{name}: the stored tree doesn't match what row {index} signed");
                self.failed(format!(
                    "the {name} log's stored tree doesn't match what row {index} signed: it was changed; run `{name} verify`"
                ));
                mismatch = Some(index);
            }
        }
        let need = tree::needed(|get| tree::append_hashes(index, leaf, get));
        let have = self.fetch_hashes(&mut *conn, &need).await?;
        let new = tree::append_hashes(index, leaf, |i| have.get(&i).copied())?;
        self.insert_hashes(conn, tree::stored_count(index), &new).await?;
        let root = self.stored_root(conn, index + 1).await?;
        let sig = self
            .checkpoint_of(index + 1, root)
            .signature(&self.signer)
            .map_err(|e| anyhow::anyhow!("signing the {name} checkpoint: {e}"))?;
        Ok(Appended { index, sig, mismatch })
    }

    /// The signed checkpoint of the tree as row `size` left it, checked against this log's key: None when that row
    /// isn't there or isn't signed (it's from before the tree).
    pub async fn checkpoint(&self, db: &Db, size: u64) -> anyhow::Result<Option<String>> {
        let mut conn = db.acquire().await?;
        let sig: Option<Option<Vec<u8>>> =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT sig FROM {} WHERE seq = ?", self.tables.rows)))
                .bind(size as i64)
                .fetch_optional(&mut *conn)
                .await?;
        let Some(Some(sig)) = sig else { return Ok(None) };
        let root = self.stored_root(&mut conn, size).await?;
        let note = self.checkpoint_of(size, root).note(&self.verifier(), &sig);
        anyhow::ensure!(note.verified_by(&self.verifier()), "the stored tree doesn't match what row {size} signed");
        Ok(Some(note.to_string()))
    }

    /// The latest signed checkpoint, if any.
    pub async fn latest_checkpoint(&self, db: &Db) -> anyhow::Result<Option<String>> {
        match self.signed_size(db).await? {
            Some(s) => self.checkpoint(db, s).await,
            None => Ok(None),
        }
    }

    /// Publish the latest checkpoint and the tiles it covers to `dir`, unless the checkpoint there is already it.
    /// The checkpoint there is replaced only by one whose tree contains it unchanged, never by a smaller or different
    /// tree: it's the evidence. One checkpoint an hour also goes into the history, never overwritten. Returns the size
    /// published.
    pub async fn publish(&self, db: &Db, dir: &Path) -> anyhow::Result<Option<u64>> {
        let Some(note) = self.latest_checkpoint(db).await? else { return Ok(None) };
        let (cp, _) = Checkpoint::open(&note, &self.verifier()).map_err(|e| anyhow::anyhow!("{e}"))?;
        // With the witnesses' cosignatures of it, when they've given them.
        let note = self.cosigned_note(db, cp.size).await?.unwrap_or(note);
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
                // The same checkpoint: written again only to add cosignatures that came since.
                let had =
                    std::fs::read_to_string(&file).ok().and_then(|t| Note::parse(&t).ok()).map_or(0, |n| n.sigs.len());
                let has = Note::parse(&note).map_or(0, |n| n.sigs.len());
                if has > had {
                    write_atomic(&file, note.as_bytes())?;
                }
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
            let root = self.stored_root(&mut conn, p.size).await?;
            anyhow::ensure!(
                root == p.root,
                "the log no longer holds the {} rows of the published checkpoint unchanged: not overwriting it; run `{} verify`",
                p.size,
                self.name
            );
        }
        // Tiles first, so a published checkpoint's tiles are always there.
        let changed = tiles::changed_tiles(published.as_ref().map_or(0, |p| p.size), cp.size);
        for tile in &changed {
            let path = dir.join(tile.path());
            if !path.exists() {
                let data = self.tile_data(db, tile).await?;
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

    /// One round of getting the log's latest checkpoint out: to the witnesses first, so the checkpoint published next
    /// carries their cosignatures, then to `dir` with `publish` (this log's [`Self::publish`], or one that refuses
    /// first). A failed publish makes the log degraded.
    pub async fn witness_and_publish(
        &self,
        db: &Db,
        client: &reqwest::Client,
        dir: Option<&Path>,
        publish: impl AsyncFnOnce(&Path) -> anyhow::Result<Option<u64>>,
    ) {
        let name = self.name;
        self.witness(db, client).await;
        if let Some(dir) = dir {
            match publish(dir).await {
                Ok(Some(size)) => tracing::info!(size, dir = %dir.display(), "{name} checkpoint published"),
                Ok(None) => {}
                Err(e) => {
                    tracing::error!("{name}: publishing the checkpoint: {e}");
                    self.failed(format!("the {name} checkpoint couldn't be published: {e}"));
                }
            }
        }
    }

    /// The signed checkpoint at `size` with every cosignature stored for it: None when that row isn't signed.
    pub async fn cosigned_note(&self, db: &Db, size: u64) -> anyhow::Result<Option<String>> {
        let Some(note) = self.checkpoint(db, size).await? else { return Ok(None) };
        let mut note = Note::parse(&note).map_err(|e| anyhow::anyhow!("{e}"))?;
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT cosigner, key_id, sig FROM {} WHERE size = ? ORDER BY cosigner",
            self.tables.cosignatures
        )))
        .bind(size as i64)
        .fetch_all(db)
        .await?;
        for r in rows {
            note.sigs.push(NoteSignature { name: r.get(0), id: r.get::<i64, _>(1) as u32, sig: r.get(2) });
        }
        Ok(Some(note.to_string()))
    }

    /// The largest tree of at most `within` rows that at least `cosigned` of the configured witnesses cosigned: (size,
    /// its note with every cosignature stored for it). Cosignatures from witnesses no longer configured don't count.
    pub async fn latest_witnessed(&self, db: &Db, cosigned: u64, within: u64) -> anyhow::Result<Option<(u64, String)>> {
        self.witnessed(db, cosigned, within, false).await
    }

    /// The smallest tree of at least `from` rows that at least `cosigned` of the configured witnesses cosigned, as
    /// [`Log::latest_witnessed`]: the earliest the witnesses held those rows (the key log monitor's transition check,
    /// sc-11949).
    pub async fn earliest_witnessed(&self, db: &Db, cosigned: u64, from: u64) -> anyhow::Result<Option<(u64, String)>> {
        self.witnessed(db, cosigned, from, true).await
    }

    async fn witnessed(
        &self,
        db: &Db,
        cosigned: u64,
        bound: u64,
        earliest: bool,
    ) -> anyhow::Result<Option<(u64, String)>> {
        if self.witnesses.is_empty() {
            return Ok(None);
        }
        let mut q = sqlx::QueryBuilder::<sqlx::Sqlite>::new(format!(
            "SELECT size FROM {} WHERE size {} ",
            self.tables.cosignatures,
            if earliest { ">=" } else { "<=" }
        ));
        q.push_bind(bound.min(i64::MAX as u64) as i64).push(" AND (");
        for (i, w) in self.witnesses.iter().enumerate() {
            q.push(if i == 0 { "(cosigner = " } else { " OR (cosigner = " });
            q.push_bind(w.key.name.clone()).push(" AND key_id = ").push_bind(w.key.id as i64).push(")");
        }
        q.push(") GROUP BY size HAVING COUNT(*) >= ").push_bind(cosigned.clamp(1, 64) as i64);
        q.push(if earliest { " ORDER BY size ASC LIMIT 1" } else { " ORDER BY size DESC LIMIT 1" });
        let size: Option<i64> = q.build_query_scalar().fetch_optional(db).await?;
        match size {
            Some(s) => Ok(self.cosigned_note(db, s as u64).await?.map(|n| (s as u64, n))),
            None => Ok(None),
        }
    }

    /// The largest size this log holds a cosignature by `w` for.
    async fn cosigned_size(&self, db: &Db, w: &Witness) -> anyhow::Result<u64> {
        let stored: Option<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT MAX(size) FROM {} WHERE cosigner = ? AND key_id = ?",
            self.tables.cosignatures
        )))
        .bind(&w.key.name)
        .bind(w.key.id as i64)
        .fetch_one(db)
        .await?;
        Ok(stored.map_or(0, |s| s as u64))
    }

    /// The last size `w` cosigned for this log, as far as this log knows: its own cosignatures, or what the witness said.
    async fn witnessed_size(&self, db: &Db, w: &Witness) -> anyhow::Result<u64> {
        let told =
            self.witness_state.lock().unwrap_or_else(|e| e.into_inner()).get(&w.state_key()).and_then(|s| s.told);
        Ok(self.cosigned_size(db, w).await?.max(told.unwrap_or(0)))
    }

    /// Give `w` the latest checkpoint, with a consistency proof from the last one it cosigned, and keep its
    /// cosignature. A witness that cosigned a different size than this log knows (a 409) is asked again from there.
    async fn witness_one(&self, db: &Db, client: &reqwest::Client, w: &Witness, latest: u64) -> anyhow::Result<()> {
        for _ in 0..2 {
            let old = self.witnessed_size(db, w).await?;
            if old >= latest {
                anyhow::ensure!(
                    self.cosigned_size(db, w).await? >= latest,
                    "it says it has cosigned the tree of {old} rows, but this log holds no cosignature of it for that"
                );
                return Ok(());
            }
            let note =
                self.checkpoint(db, latest).await?.ok_or_else(|| anyhow::anyhow!("row {latest} isn't signed"))?;
            let note = Note::parse(&note).map_err(|e| anyhow::anyhow!("{e}"))?;
            let proof = if old > 0 { self.consistency_proof(db, old, latest).await? } else { vec![] };
            let body = cosign::add_checkpoint_body(old, &proof, &note).map_err(|e| anyhow::anyhow!("{e}"))?;
            let url = format!("{}/add-checkpoint", w.url.trim_end_matches('/'));
            let r = client.post(&url).body(body).send().await?;
            let status = r.status();
            let text = read_capped(r).await?;
            // The answer's text never goes into an error: errors reach the logs and /healthz.
            match status.as_u16() {
                200 => {
                    let sigs = cosign::read_cosignatures(&text)
                        .map_err(|_| anyhow::anyhow!("its answer isn't cosignature lines"))?;
                    let Some(sig) = sigs.iter().find(|s| w.key.check(&note.text, s).is_some()) else {
                        anyhow::bail!("its answer has no cosignature that verifies with its key");
                    };
                    sqlx::query(sqlx::AssertSqlSafe(format!(
                        "INSERT OR IGNORE INTO {} (size, cosigner, key_id, sig, at) VALUES (?, ?, ?, ?, ?)",
                        self.tables.cosignatures
                    )))
                    .bind(latest as i64)
                    .bind(&sig.name)
                    .bind(sig.id as i64)
                    .bind(&sig.sig)
                    .bind(now_ms())
                    .execute(db)
                    .await?;
                    return Ok(());
                }
                409 => {
                    let size = text
                        .strip_suffix('\n')
                        .filter(|t| {
                            !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()) && (t == &"0" || !t.starts_with('0'))
                        })
                        .and_then(|t| t.parse::<u64>().ok())
                        .ok_or_else(|| anyhow::anyhow!("a 409 without its size"))?;
                    anyhow::ensure!(
                        size <= latest,
                        "it has cosigned a tree of {size} for this log, larger than the log's {latest}: the log lost rows, or another copy of it is running"
                    );
                    let mut st = self.witness_state.lock().unwrap_or_else(|e| e.into_inner());
                    st.entry(w.state_key()).or_default().told = Some(size);
                }
                code => anyhow::bail!("it answered {code}"),
            }
        }
        anyhow::bail!("it kept answering 409")
    }

    /// Submit the latest checkpoint to every witness; a witness behind the log for longer than [`WITNESS_LAG`] makes
    /// the log degraded.
    pub async fn witness(&self, db: &Db, client: &reqwest::Client) {
        let name = self.name;
        if self.witnesses.is_empty() {
            return;
        }
        let latest = match self.signed_size(db).await {
            Ok(l) => l,
            Err(e) => return tracing::error!("{name}: reading the log's size for the witnesses: {e}"),
        };
        let Some(latest) = latest else { return };
        let tried =
            futures::future::join_all(self.witnesses.iter().map(|w| self.witness_one(db, client, w, latest))).await;
        for (w, r) in self.witnesses.iter().zip(tried) {
            // Behind until this log holds its cosignature: what a witness says about itself doesn't count.
            let behind = match self.cosigned_size(db, w).await {
                Ok(size) => size < latest,
                Err(_) => true,
            };
            let mut st = self.witness_state.lock().unwrap_or_else(|e| e.into_inner());
            let s = st.entry(w.state_key()).or_default();
            s.error = r.err().map(|e| {
                tracing::warn!(witness = %w.key.name, "{name}: the witness didn't cosign: {e}");
                e.to_string()
            });
            s.behind_since = if behind { Some(s.behind_since.unwrap_or_else(std::time::Instant::now)) } else { None };
            if let Some(since) = s.behind_since
                && since.elapsed() >= WITNESS_LAG
            {
                let why = s.error.clone().unwrap_or_else(|| "no answer yet".into());
                drop(st);
                self.failed(format!(
                    "the {name} log's witness {} hasn't cosigned its latest checkpoint for {} minutes ({why})",
                    w.key.name,
                    WITNESS_LAG.as_secs() / 60
                ));
            }
        }
    }

    /// The proof that leaf `index` is in the tree of `size` leaves.
    pub async fn inclusion_proof<'c, E>(&self, ex: E, index: u64, size: u64) -> anyhow::Result<Vec<Hash>>
    where
        E: sqlx::Executor<'c, Database = sqlx::Sqlite>,
    {
        let need = tree::needed(|get| tree::inclusion_proof(index, size, get));
        let have = self.fetch_hashes(ex, &need).await?;
        Ok(tree::inclusion_proof(index, size, |i| have.get(&i).copied())?)
    }

    /// The proof that the tree of `old` leaves is a prefix of the tree of `new`.
    pub async fn consistency_proof(&self, db: &Db, old: u64, new: u64) -> anyhow::Result<Vec<Hash>> {
        let need = tree::needed(|get| tree::consistency_proof(old, new, get));
        let have = self.fetch_hashes(db, &need).await?;
        Ok(tree::consistency_proof(old, new, |i| have.get(&i).copied())?)
    }

    /// A tile's data (C2SP tlog-tiles), from the stored hashes.
    pub async fn tile_data<'c, E>(&self, db: E, tile: &Tile) -> anyhow::Result<Vec<u8>>
    where
        E: sqlx::Executor<'c, Database = sqlx::Sqlite>,
    {
        let have = self.fetch_hashes(db, &tile.hash_indexes()).await?;
        tile.data(|i| have.get(&i).copied()).ok_or_else(|| anyhow::anyhow!("tile {} has hashes missing", tile.path()))
    }
}

/// Whether a wider copy of the partial `tile` is published (the full tile, or a wider partial) that begins with
/// `data`, the narrower tile's own bytes: publishing removes the narrower ones then, so a partial tile that's gone
/// isn't missing (sc-12334: a publish during `audit verify`). Only a copy holding the same hashes counts, so an empty
/// or made-up wider file can't stand in for a deleted tile.
pub(crate) fn has_wider_copy(dir: &Path, tile: &Tile, data: &[u8]) -> bool {
    has_wider_copy_reading(dir, tile, data, |p| std::fs::read(p))
}

/// [`has_wider_copy`], reading files with `read`. A copy listed and then gone before it's read was removed by a publish
/// that wrote a wider one first (sc-13298: verify listed `000.p/53`, a publish wrote `56` and removed `53`, and the
/// read failed), so the folder is listed again, a few times at most.
fn has_wider_copy_reading(
    dir: &Path,
    tile: &Tile,
    data: &[u8],
    read: impl Fn(&Path) -> std::io::Result<Vec<u8>>,
) -> bool {
    if data.is_empty() {
        return false;
    }
    let base = Tile { width: tiles::WIDTH, ..*tile }.path();
    let holds = |p: &Path, vanished: &mut bool| match read(p) {
        Ok(d) => d.starts_with(data),
        Err(e) => {
            *vanished |= e.kind() == std::io::ErrorKind::NotFound;
            false
        }
    };
    for _ in 0..5 {
        // The full tile not being there yet is the usual case, not a race.
        if holds(&dir.join(&base), &mut false) {
            return true;
        }
        let mut vanished = false;
        let wider: Vec<PathBuf> = std::fs::read_dir(dir.join(format!("{base}.p")))
            .map(|rd| {
                rd.flatten()
                    .filter(|e| {
                        e.file_name().to_str().and_then(|w| w.parse::<u64>().ok()).is_some_and(|w| w > tile.width)
                    })
                    .map(|e| e.path())
                    .collect()
            })
            .unwrap_or_default();
        if wider.iter().any(|p| holds(p, &mut vanished)) {
            return true;
        }
        if !vanished {
            return false;
        }
    }
    false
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

#[cfg(test)]
mod tests {
    use super::*;

    /// sc-13298: verify listed the wider copy `53`, then a publish wrote `56` and removed `53` before verify read it.
    /// Listing the folder again finds `56`; a copy that's simply not there is still no copy.
    #[test]
    fn a_wider_copy_removed_while_it_is_read_is_looked_for_again() {
        let dir = tempfile::tempdir().unwrap();
        let tile = Tile { level: 0, index: 0, width: 50 };
        let at = |width| dir.path().join(Tile { width, ..tile }.path());
        let want = vec![1u8; 50 * 32];
        std::fs::create_dir_all(at(53).parent().unwrap()).unwrap();
        std::fs::write(at(53), [want.as_slice(), &[2u8; 3 * 32]].concat()).unwrap();
        let publish_in_between = std::cell::Cell::new(true);
        let read = |p: &Path| {
            if p == at(53) && publish_in_between.replace(false) {
                std::fs::write(at(56), [want.as_slice(), &[3u8; 6 * 32]].concat()).unwrap();
                std::fs::remove_file(at(53)).unwrap();
            }
            std::fs::read(p)
        };
        assert!(has_wider_copy_reading(dir.path(), &tile, &want, read));
        std::fs::remove_file(at(56)).unwrap();
        assert!(!has_wider_copy(dir.path(), &tile, &want), "nothing wider left");
    }

    const OTHER: Tables = Tables { rows: "other_log", hashes: "other_hashes", cosignatures: "other_cosignatures" };

    /// A log with tables of its own, appending inside a transaction its caller holds: the shape the key log will take.
    #[tokio::test]
    async fn a_log_with_other_tables_appends_in_its_callers_transaction_and_proves_inclusion() {
        let db = crate::db::open_memory().await.unwrap();
        for sql in [
            "CREATE TABLE other_log (seq INTEGER PRIMARY KEY, body BLOB NOT NULL, sig BLOB)",
            "CREATE TABLE other_hashes (idx INTEGER PRIMARY KEY, hash BLOB NOT NULL)",
            "CREATE TABLE other_cosignatures (size INTEGER NOT NULL, cosigner TEXT NOT NULL, key_id INTEGER NOT NULL,
             sig BLOB NOT NULL, at INTEGER NOT NULL, PRIMARY KEY (size, cosigner, key_id))",
        ] {
            sqlx::query(sql).execute(&db).await.unwrap();
        }
        let signer = log_signer(b"fleetlayer-test-log-key/1\0", "fleetlayer-test/", b"test-unkeyed", Some(b"k"));
        assert!(signer.name.starts_with("fleetlayer-test/"));
        assert_ne!(signer.name, log_signer(b"another domain\0", "fleetlayer-test/", b"test-unkeyed", Some(b"k")).name);
        let log = Log::new("test", OTHER, signer);
        let mut leaves = vec![];
        for i in 0..5u8 {
            let body = vec![i; 3];
            let leaf = tree::leaf_hash(&body);
            let mut tx = db.begin_with("BEGIN IMMEDIATE").await.unwrap();
            let a = log.append_leaf(&mut tx, leaf).await.unwrap();
            assert_eq!((a.index, a.mismatch), (i as u64, None));
            sqlx::query("INSERT INTO other_log (seq, body, sig) VALUES (?, ?, ?)")
                .bind(a.index as i64 + 1)
                .bind(&body)
                .bind(&a.sig)
                .execute(&mut *tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
            leaves.push(leaf);
        }
        // A transaction rolled back leaves nothing behind.
        let mut tx = db.begin_with("BEGIN IMMEDIATE").await.unwrap();
        log.append_leaf(&mut tx, tree::leaf_hash(b"dropped")).await.unwrap();
        tx.rollback().await.unwrap();
        assert_eq!(log.rows(&db).await.unwrap(), 5);
        assert_eq!(log.signed_size(&db).await.unwrap(), Some(5));
        assert_eq!(log.hash_count(&db).await.unwrap(), tree::stored_count(5));
        let audit_rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_log").fetch_one(&db).await.unwrap();
        assert_eq!(audit_rows, 0, "the audit log's tables aren't touched");

        let note = log.latest_checkpoint(&db).await.unwrap().unwrap();
        let (cp, _) = Checkpoint::open(&note, &log.verifier()).unwrap();
        assert_eq!(cp.size, 5);
        let mut reference = fleetlayer_tlog::MemoryTree::new();
        for i in 0..5u8 {
            reference.push(&[i; 3]);
        }
        assert_eq!(cp.root, reference.root(5).unwrap());
        let proof = log.inclusion_proof(&db, 3, 5).await.unwrap();
        tree::verify_inclusion(3, 5, &leaves[3], &proof, &cp.root).unwrap();
        let old = Checkpoint::open(&log.checkpoint(&db, 2).await.unwrap().unwrap(), &log.verifier()).unwrap().0;
        let c = log.consistency_proof(&db, 2, 5).await.unwrap();
        tree::verify_consistency(2, 5, &old.root, &cp.root, &c).unwrap();

        let dir = tempfile::tempdir().unwrap();
        assert_eq!(log.publish(&db, dir.path()).await.unwrap(), Some(5));
        assert!(dir.path().join(CHECKPOINT_FILE).exists());
    }
}
