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

use fleetlayer_tlog::note::NoteSignature;
use fleetlayer_tlog::tiles;
use fleetlayer_tlog::tree::{self, Hash};
use fleetlayer_tlog::{Actor, AuditEntry, Checkpoint, Frontier, NoteSigner, NoteVerifier};
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use sqlx::Row;
use tokio::sync::Mutex;

use crate::db::{Db, now_ms};

pub mod retention;
pub use crate::tlog::{CHECKPOINT_FILE, HISTORY_DIR, Witness, witness_client};
use crate::tlog::{Log, PAGE, leaves_for};

const REPEAT_WINDOW_MS: i64 = 60_000;
/// Tries of a write that finds the database busy, and the pause before each retry.
const WRITE_TRIES: u32 = 3;
const RETRY_AFTER: [Duration; 2] = [Duration::from_millis(250), Duration::from_secs(1)];
/// How often the latest checkpoint is published while the log grows.
const PUBLISH_EVERY: Duration = Duration::from_secs(60);
/// Problems listed before `verify` only counts them.
const MAX_LISTED: usize = 20;
/// What the log key is derived from when no key file is given: public, so anyone could sign such checkpoints.
const UNKEYED: &[u8] = b"fleetlayer-audit-unkeyed";
/// What the log key's seed starts with, before the key file's secret.
const KEY_DOMAIN: &[u8] = b"fleetlayer-audit-log-key/1\0";
/// What the log key's name (the checkpoints' origin) starts with.
const ORIGIN_PREFIX: &str = "fleetlayer-audit/";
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

/// A denial seen again: (first seen, repeats since, tenant, entry, its names).
type Repeat = (i64, i64, String, Entry, Labels);

/// The names an entry's subject and target went by, when [`by_session_id`] recorded them by session ID.
#[derive(Debug, Clone, Default)]
pub struct Labels {
    pub subject: Option<String>,
    pub target: Option<String>,
}

/// An entry with each session it names (`<tab>@<node>`, one session the plane knows now) by its ID, so the log, which
/// can never be changed, never keeps a session's name in its tree (sc-9581): the names go beside it, in
/// `audit_labels`. Anything else (people, services, channels, tools) is kept as it is. A node's signed statements
/// never come through here: their entries are what the node signed.
async fn by_session_id(db: &Db, tenant: &str, mut e: Entry) -> (Entry, Labels) {
    let mut labels = Labels::default();
    if let Some(id) = crate::db::session_subject(db, tenant, &e.subject).await.filter(|id| *id != e.subject) {
        labels.subject = Some(std::mem::replace(&mut e.subject, id));
    }
    if let Some(id) = crate::db::session_subject(db, tenant, &e.target).await.filter(|id| *id != e.target) {
        labels.target = Some(std::mem::replace(&mut e.target, id));
    }
    (e, labels)
}

/// The log's signing key, from the audit key file's secret (or [`UNKEYED`]). Its name, the checkpoints' origin, comes
/// from its public key, so two logs never share one.
pub fn log_signer(key: Option<&[u8]>) -> NoteSigner {
    crate::tlog::log_signer(KEY_DOMAIN, ORIGIN_PREFIX, UNKEYED, key)
}

pub struct Audit {
    /// The tree, its key, where it's published (`--audit-anchor-dir`) and its witnesses.
    pub log: Log,
    /// The audit key file's secret, for the HMAC chain of rows from before the tree.
    key: Option<Vec<u8>>,
    write: Mutex<()>,
    /// Denials seen again within the window: key → (first seen, repeats since, entry).
    repeats: Mutex<HashMap<String, Repeat>>,
    /// Since when `/healthz` has found the database busy (no connection free), while it is.
    pub db_busy_since: std::sync::Mutex<Option<std::time::Instant>>,
    /// How long rows are kept (`audit_retention_days`), and where pruned ones go first.
    retention: Option<retention::Retention>,
    /// Why the last prune failed, until one succeeds: `/healthz` says so meanwhile.
    prune_failed: std::sync::Mutex<Option<String>>,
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
            log: Log::new("audit", crate::tlog::AUDIT, log_signer(key.as_deref())),
            key,
            write: Mutex::new(()),
            repeats: Mutex::default(),
            db_busy_since: Default::default(),
            retention: None,
            prune_failed: Default::default(),
        }
    }

    pub fn with_retention(mut self, r: Option<retention::Retention>) -> Audit {
        self.retention = r;
        self
    }

    pub fn retention(&self) -> Option<&retention::Retention> {
        self.retention.as_ref()
    }

    /// Prune rows past the retention, when one is set, and remember whether it worked for [`Self::degraded`].
    pub async fn prune(&self, db: &Db) -> Option<retention::Pruned> {
        let r = self.retention.as_ref()?;
        let done = retention::prune(self, db, r, now_ms()).await;
        let mut failed = self.prune_failed.lock().unwrap_or_else(|e| e.into_inner());
        match done {
            Ok(p) => {
                *failed = None;
                Some(p)
            }
            Err(e) => {
                tracing::error!("audit: pruning rows past the retention: {e}");
                *failed = Some(format!("the audit log's old rows couldn't be pruned: {e}"));
                None
            }
        }
    }

    pub fn with_anchors(mut self, dir: Option<PathBuf>) -> Audit {
        self.log = self.log.with_anchors(dir);
        self
    }

    pub fn with_witnesses(mut self, witnesses: Vec<Witness>) -> Audit {
        self.log = self.log.with_witnesses(witnesses);
        self
    }

    pub fn anchors(&self) -> Option<&Path> {
        self.log.anchors()
    }

    /// The key that checks this log's checkpoints, written `<name>+<id>+<key>`.
    pub fn verifier(&self) -> NoteVerifier {
        self.log.verifier()
    }

    /// Why the audit log is failing, if a write failed within the last [`crate::tlog::DEGRADED_FOR`].
    /// Or why the last prune failed, until one succeeds.
    pub fn degraded(&self) -> Option<String> {
        self.log.degraded().or_else(|| self.prune_failed.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn failed(&self, why: String) {
        self.log.failed(why)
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

    /// Give the first `rows` rows their hashes in the tree, where they have none yet (rows from before the tree).
    async fn catch_up(&self, conn: &mut sqlx::SqliteConnection, rows: u64) -> anyhow::Result<()> {
        self.log.catch_up(conn, rows, ROW_COLUMNS, |r| row_entry(r).map(|e| e.leaf())).await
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
        let rows = self.log.rows(&mut *tx).await?;
        self.catch_up(&mut tx, rows).await?;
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
        // The tree's hashes and the row's signature; a stored tree that no longer matches what the last row signed is
        // reported (degraded, and `audit verify` names the rows) but written past.
        let appended = self.log.append_leaf(&mut tx, entry.leaf()).await?;
        let index = appended.index;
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
        .bind(appended.sig)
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
        Ok((index, appended.mismatch))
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
            self.catch_up(&mut tx, rows).await?;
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
        let (e, labels) = by_session_id(db, tenant, e).await;
        if e.decision == "denied" || e.decision == "asked" {
            let key = format!("{tenant}\u{1f}{}\u{1f}{}\u{1f}{}\u{1f}{}", e.decision, e.subject, e.verb, e.target);
            let mut repeats = self.repeats.lock().await;
            if let Some(r) = repeats.get_mut(&key)
                && now_ms() - r.0 < REPEAT_WINDOW_MS
            {
                r.1 += 1;
                return Ok(());
            }
            repeats.insert(key, (now_ms(), 0, tenant.to_string(), e.clone(), labels.clone()));
        }
        self.labelled(db, tenant, &e, 1, &labels).await
    }

    /// [`Self::write`], then the names its subject and target went by, when they were recorded by session ID.
    async fn labelled(&self, db: &Db, tenant: &str, e: &Entry, count: i64, labels: &Labels) -> anyhow::Result<()> {
        let index = self.append(db, tenant, e, count, None, None).await?;
        // The names are for reading the log, outside its tree: the decision is logged already, so a name that can't be
        // kept doesn't make it fail.
        if (labels.subject.is_some() || labels.target.is_some())
            && let Err(e) = sqlx::query("INSERT OR REPLACE INTO audit_labels (seq, subject, target) VALUES (?, ?, ?)")
                .bind(index as i64 + 1)
                .bind(&labels.subject)
                .bind(&labels.target)
                .execute(db)
                .await
        {
            tracing::warn!("audit: keeping row {}'s names: {e}", index + 1);
        }
        Ok(())
    }

    /// Write the counted repeats of denials whose minute is up.
    pub async fn flush(&self, db: &Db) -> anyhow::Result<()> {
        let due: Vec<(String, i64, Entry, Labels)> = {
            let mut repeats = self.repeats.lock().await;
            let now = now_ms();
            let keys: Vec<String> =
                repeats.iter().filter(|(_, r)| now - r.0 >= REPEAT_WINDOW_MS).map(|(k, _)| k.clone()).collect();
            keys.into_iter()
                .filter_map(|k| repeats.remove(&k))
                .filter(|r| r.1 > 0)
                .map(|(_, n, t, e, l)| (t, n, Entry { reason: format!("{} (repeated)", e.reason), ..e }, l))
                .collect()
        };
        for (tenant, n, e, l) in due {
            self.labelled(db, &tenant, &e, n, &l).await?;
        }
        Ok(())
    }

    /// The entry at leaf `index`, encoded as its leaf was (`AuditEntry::encode`).
    pub async fn entry(&self, db: &Db, index: u64) -> anyhow::Result<Option<Vec<u8>>> {
        let row = sqlx::query(sqlx::AssertSqlSafe(format!("SELECT {ROW_COLUMNS} FROM audit_log WHERE seq = ?")))
            .bind(index as i64 + 1)
            .fetch_optional(db)
            .await?;
        // Below the horizon a row was pruned by policy: say so, rather than that it isn't there.
        if row.is_none()
            && let Some(h) = retention::horizon(db).await?
            && index + 1 < h.seq
        {
            anyhow::bail!("{}", retention::pruned_message(index + 1, &h));
        }
        row.map(|r| row_entry(&r).map(|e| e.encode()).map_err(|why| anyhow::anyhow!("audit row {}: {why}", index + 1)))
            .transpose()
    }

    /// [`Log::publish`], unless the log holds a row that says its stored tree was changed: then nothing is published
    /// until someone has looked (`audit verify`).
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
        self.log.publish(db, dir).await
    }
}

/// Whether a line of [`verify`]'s report is a problem found, not one of its summary lines.
pub fn is_problem(line: &str) -> bool {
    !(line.starts_with("Audit log:")
        || line.starts_with("Rows from before the tree:")
        || line.starts_with("Published:")
        || line.starts_with("No anchor folder given")
        || line.starts_with("Witness ")
        || line.ends_with("weren't checked")
        || line.starts_with("Result:")
        || line.ends_with("aren't published yet")
        || line.ends_with("aren't signed yet")
        // A horizon's own lines (`retention_report`): what was pruned and archived, not a finding.
        || (line.starts_with("Rows 1..") && line.contains(" pruned on "))
        || (line.starts_with("Archive ") && line.ends_with("pruned rows checked against the tree"))
        || line.starts_with("No archive: ")
        || line.starts_with("The pruned rows were never committed outside")
        || line.ends_with("are left for the next one"))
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
    // Every read below sees one snapshot of the database: rows appended or pruned while the check runs (the log grows
    // all the time) would otherwise look like rows removed from the end or hashes past the last row (sc-12334). The
    // anchor folder was read first, so it never names a size this snapshot hasn't reached.
    let mut tx = db.begin().await?;
    // The witnesses' cosignatures, each checked against the tree at its size.
    let cosigs: Vec<(u64, NoteSignature)> =
        sqlx::query("SELECT size, cosigner, key_id, sig FROM audit_cosignatures ORDER BY size")
            .fetch_all(&mut *tx)
            .await?
            .into_iter()
            .map(|r| {
                let sig = NoteSignature { name: r.get(1), id: r.get::<i64, _>(2) as u32, sig: r.get(3) };
                (r.get::<i64, _>(0) as u64, sig)
            })
            .collect();
    let wanted: BTreeSet<u64> =
        published.iter().map(|p| p.cp.size).chain(cosigs.iter().map(|(size, _)| *size)).collect();
    let mut roots: HashMap<u64, Hash> = HashMap::new();
    // Below a horizon rows were pruned (`retention`): start from the tree just before row S, rebuilt from the stored
    // hashes, and take older published or cosigned sizes' roots from those hashes too.
    let horizon = retention::horizon(&mut *tx).await?;
    let start = horizon.as_ref().map_or(0, |h| h.seq - 1);
    // A horizon past the tree's hashes can't be started from: that's the finding.
    if start > 0 && leaves_for(audit.log.hash_count(&mut *tx).await?).unwrap_or(0) <= start {
        let why = format!("the horizon at row {} is past the tree's hashes", start + 1);
        return Ok((vec![format!("Audit log: {why}"), why, "Result: FAILED".into()], false));
    }
    if start > 0 {
        for &size in wanted.iter().filter(|&&size| size <= start) {
            roots.insert(size, audit.log.stored_root(&mut tx, size).await?);
        }
    }
    let mut horizon_row_at: Option<i64> = None;

    // Rows from before the tree have no hashes until the control plane has sealed the log once: their chain covers
    // them until then.
    let built = leaves_for(audit.log.hash_count(&mut *tx).await?).unwrap_or(0);
    let mut frontier = match start {
        0 => Frontier::new(),
        n => retention::frontier_at(audit, &mut *tx, n).await?,
    };
    let (mut legacy_rows, mut legacy_prev, mut in_legacy) = (0u64, LEGACY_GENESIS.to_string(), start == 0);
    let mut signed = 0u64;
    // Every sign key nodes have had, for their statements: (tenant, node, kid) → key.
    let node_keys: HashMap<(String, String, String), String> =
        sqlx::query("SELECT tenant, node, kid, key FROM node_sign_keys")
            .fetch_all(&mut *tx)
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
        .fetch_all(&mut *tx)
        .await?;
        let Some(last) = page.last() else { break };
        let from = tree::stored_count(frontier.size());
        let to = tree::stored_count(last.get::<i64, _>("seq") as u64);
        let stored: HashMap<u64, Vec<u8>> =
            sqlx::query("SELECT idx, hash FROM audit_hashes WHERE idx >= ? AND idx < ?")
                .bind(from as i64)
                .bind(to as i64)
                .fetch_all(&mut *tx)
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
            if let Some(h) = horizon.as_ref().filter(|h| h.seq == seq as u64) {
                horizon_row_at = Some(entry.at);
                if root != h.root {
                    problems.add(format!("row {seq}: the horizon's root isn't the tree's at this row"));
                }
            }
            match r.get::<Option<Vec<u8>>, _>("sig") {
                Some(sig) => {
                    signed += 1;
                    if !audit.log.checkpoint_of(frontier.size(), root).note(&log, &sig).verified_by(&log) {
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
    let all: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE seq > ?")
        .bind(start as i64)
        .fetch_one(&mut *tx)
        .await?;
    if all as u64 > rows - start {
        problems.add(format!(
            "{} rows are outside the log's positions {}..{rows}",
            all as u64 - (rows - start),
            start + 1
        ));
    }
    let extra = audit.log.hash_count(&mut *tx).await?.saturating_sub(tree::stored_count(rows));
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
    let mut archived_newer = vec![];
    if let Some(h) = &horizon {
        let outside = (anchors.is_some(), &published[..], &cosigs[..]);
        archived_newer =
            retention_report(audit, &mut tx, h, (horizon_row_at, rows), outside, (&mut report, &mut problems)).await?;
    }
    if legacy_rows > 0 {
        report.push(format!(
            "Rows from before the tree: {legacy_rows}, their chain {}",
            if audit.keyed() { "HMAC recomputed with the key" } else { "recomputed with plain SHA-256 (no key)" }
        ));
    }
    if rows > 0 && signed == 0 {
        report.push(format!("rows 1..{rows} aren't signed yet"));
    }
    let mut unknown = 0usize;
    for (size, sig) in &cosigs {
        let Some(root) = roots.get(size) else {
            problems
                .add(format!("{}'s cosignature covers {size} rows but there are {rows}: rows were removed", sig.name));
            continue;
        };
        let text = audit.log.checkpoint_of(*size, *root).text();
        match audit.log.witnesses().iter().find(|w| w.key.name == sig.name && w.key.id == sig.id) {
            Some(w) if w.key.check(&text, sig).is_none() => problems.add(format!(
                "{}'s cosignature of {size} rows doesn't match the log (the rows it covers changed)",
                sig.name
            )),
            Some(_) => {}
            None => unknown += 1,
        }
    }
    for w in audit.log.witnesses() {
        let last = cosigs.iter().filter(|(_, s)| s.name == w.key.name && s.id == w.key.id).map(|(n, _)| *n).max();
        report.push(match last {
            Some(n) if n >= rows => format!("Witness {}: cosigned the whole log", w.key.name),
            Some(n) => format!("Witness {}: cosigned {n} of {rows} rows", w.key.name),
            None => format!("Witness {}: hasn't cosigned yet", w.key.name),
        });
    }
    if unknown > 0 {
        report.push(format!("{unknown} cosignatures from witnesses not in audit_witnesses weren't checked"));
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
                        // and the latest checkpoint's stay, until a publish while this runs widens the latest's: then
                        // the wider copy must hold this tile's hashes, as the snapshot has them.
                        let latest = Some(*size) == latest_published;
                        let widened = !tile.full()
                            && latest
                            && match audit.log.tile_data(&mut *tx, &tile).await {
                                Ok(want) => crate::tlog::has_wider_copy(dir, &tile, &want),
                                Err(_) => false,
                            };
                        if tile.full() || (latest && !widened) {
                            problems.add(format!("{}: is missing", path.display()));
                        }
                        continue;
                    };
                    tiles_checked += 1;
                    if audit.log.tile_data(&mut *tx, &tile).await.ok().as_deref() != Some(data.as_slice()) {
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
    drop(tx);
    // Archived rows past the snapshot: a prune archives only rows weeks older than the log's end, so they're rows written
    // since the snapshot began only when the live log has them too; past its live end they're no rows of the log at all
    // (planted, or the log cut back below rows it had archived).
    if !archived_newer.is_empty() {
        let live: Option<i64> = sqlx::query_scalar("SELECT MAX(seq) FROM audit_log").fetch_one(db).await?;
        let live = live.unwrap_or(0) as u64;
        let (later, past): (Vec<u64>, Vec<u64>) = archived_newer.iter().partition(|&&seq| seq <= live);
        if !later.is_empty() {
            report.push(format!("{} rows archived after this check began are left for the next one", later.len()));
        }
        if let (Some(first), n) = (past.iter().min(), past.len()) {
            problems.add(format!("{n} archived rows are past the log's end (row {live}), the first row {first}"));
        }
    }
    let ok = problems.listed.is_empty();
    report.extend(problems.listed);
    if problems.more > 0 {
        report.push(format!("{} more problems", problems.more));
    }
    report.push(if ok { "Result: OK".into() } else { "Result: FAILED".into() });
    Ok((report, ok))
}

/// What `audit verify` says about a horizon (`retention`): that the rows below it were pruned and when, whether row S
/// is older than the retention, whether the prune recorded itself, whether someone outside saw the rows first, and
/// whether they're archived (checking the archive when there is one).
async fn retention_report(
    audit: &Audit,
    conn: &mut sqlx::SqliteConnection,
    h: &retention::Horizon,
    (row_at, rows): (Option<i64>, u64),
    (anchored, published, cosigs): (bool, &[Published], &[(u64, NoteSignature)]),
    (report, problems): (&mut Vec<String>, &mut Problems),
) -> anyhow::Result<Vec<u64>> {
    let s = h.seq;
    report.push(format!(
        "Rows 1..{} pruned on {} (row {s} and the tree's hashes kept; the tree up to row {s} checked by its signature)",
        s - 1,
        retention::date(h.pruned_at)
    ));
    if row_at.is_some_and(|at| at != h.at) {
        problems.add(format!("the horizon's time isn't row {s}'s own"));
    }
    match (audit.retention(), row_at) {
        (_, None) => problems.add(format!("the horizon names row {s}, which isn't in the log")),
        (None, _) => problems.add(format!("rows before {s} were pruned, but no audit_retention_days is set")),
        (Some(r), Some(at)) if at > h.pruned_at - i64::from(r.days) * 86_400_000 => problems.add(format!(
            "row {s}, the horizon, is from {}: newer than the retention of {} days allowed when it was set",
            retention::date(at),
            r.days
        )),
        _ => {}
    }
    let recorded: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_log WHERE verb = 'audit' AND decision = ? AND target = ? AND seq > ?",
    )
    .bind(retention::DECISION)
    .bind(retention::target(s))
    .bind(s as i64)
    .fetch_one(&mut *conn)
    .await?;
    if recorded == 0 {
        problems.add(format!("the horizon at row {s} has no row of its own recording the prune"));
    }
    let seen_outside = published.iter().any(|p| p.cp.size >= s) || cosigs.iter().any(|(size, _)| *size >= s);
    if !anchored && audit.log.witnesses().is_empty() {
        report.push("The pruned rows were never committed outside this database (no anchor folder, no witness)".into());
    } else if !seen_outside {
        problems.add(format!("no published checkpoint or cosignature covers the horizon at row {s}"));
    }
    match audit.retention().and_then(|r| r.archive.as_deref()) {
        Some(dir) => {
            let (checked, newer, found) = retention::check_archive(audit, conn, dir, rows).await?;
            report.push(format!("Archive {}: {checked} pruned rows checked against the tree", dir.display()));
            for p in found {
                problems.add(p);
            }
            return Ok(newer);
        }
        None => report.push(format!("No archive: rows 1..{} are gone", s - 1)),
    }
    Ok(vec![])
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
    // Pruning: first a few minutes after start (anchors published, witnesses asked), then daily, or hourly after a
    // failure until one succeeds.
    let mut next_prune = std::time::Instant::now() + Duration::from_secs(300);
    let witness_client = witness_client();
    loop {
        tick.tick().await;
        if let Err(e) = drain_outbox(&app.audit, &app.db).await {
            tracing::error!("audit: appending queued membership changes: {e}");
        }
        if let Err(e) = app.audit.flush(&app.db).await {
            tracing::error!("audit: writing counted denials: {e}");
        }
        if app.audit.retention().is_some() && std::time::Instant::now() >= next_prune {
            let ok = app.audit.prune(&app.db).await.is_some();
            next_prune = std::time::Instant::now() + Duration::from_secs(if ok { 86_400 } else { 3_600 });
        }
        if last_publish.elapsed() < PUBLISH_EVERY {
            continue;
        }
        last_publish = std::time::Instant::now();
        app.audit
            .log
            .witness_and_publish(&app.db, &witness_client, anchors.as_deref(), async |dir| {
                app.audit.publish(&app.db, dir).await
            })
            .await;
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
    use crate::tlog::{WITNESS_ANSWER_MAX, WITNESS_LAG};
    use fleetlayer_tlog::Note;
    use fleetlayer_tlog::cosign;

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
    async fn sessions_are_recorded_by_id_with_their_names_beside_the_tree() {
        let db = crate::db::open_memory().await.unwrap();
        let t = crate::db::DEFAULT_TENANT;
        let live = serde_json::json!({"sessionId": "s1", "meta": {"tab": "ci", "running": true}});
        crate::db::replace_sessions(&db, t, "n", &[live]).await.unwrap();
        let a = Audit::new(Some(b"k".to_vec()));
        let e = |subject: &str, target: &str| Entry {
            decision: "allowed".into(),
            subject: subject.into(),
            verb: "message".into(),
            target: target.into(),
            reason: "r".into(),
        };
        a.record(&db, t, e("ci@n", "person:sam")).await.unwrap();
        a.record(&db, t, e("service:deck", "ci@n")).await.unwrap();
        a.record(&db, t, e("-@n", "nobody@n")).await.unwrap();
        let rows: Vec<(String, String, Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT a.subject, a.target, l.subject, l.target FROM audit_log a
             LEFT JOIN audit_labels l ON l.seq = a.seq ORDER BY a.seq",
        )
        .fetch_all(&db)
        .await
        .unwrap();
        let s = |x: &str| Some(x.to_string());
        assert_eq!(
            rows,
            vec![
                ("s1@n".into(), "person:sam".into(), s("ci@n"), None),
                ("service:deck".into(), "s1@n".into(), None, s("ci@n")),
                ("-@n".into(), "nobody@n".into(), None, None),
            ]
        );
    }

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

    /// A witness as C2SP tlog-witness describes one: it checks the log's signature and that each checkpoint contains
    /// the last it cosigned, answers 409 with its size when told the wrong one, and cosigns.
    async fn fake_witness(
        log: NoteVerifier,
        key: fleetlayer_tlog::CosignerKey,
        start: (u64, Hash),
    ) -> (String, std::sync::Arc<std::sync::Mutex<(u64, Hash)>>) {
        use axum::extract::State;
        use axum::http::StatusCode;
        type St =
            (NoteVerifier, std::sync::Arc<fleetlayer_tlog::CosignerKey>, std::sync::Arc<std::sync::Mutex<(u64, Hash)>>);
        async fn add(State((log, key, last)): State<St>, body: String) -> (StatusCode, String) {
            let Ok((old, proof, note, cp)) = cosign::read_add_checkpoint(&body) else {
                return (StatusCode::BAD_REQUEST, "bad body".into());
            };
            if !note.verified_by(&log) {
                return (StatusCode::FORBIDDEN, "not signed by the log".into());
            }
            let mut last = last.lock().unwrap();
            if old != last.0 {
                return (StatusCode::CONFLICT, format!("{}\n", last.0));
            }
            if old > 0 && tree::verify_consistency(old, cp.size, &last.1, &cp.root, &proof).is_err() {
                return (StatusCode::UNPROCESSABLE_ENTITY, "inconsistent".into());
            }
            *last = (cp.size, cp.root);
            (StatusCode::OK, format!("{}\n", key.cosign(&note.text, 1_765_000_000).line()))
        }
        let last = std::sync::Arc::new(std::sync::Mutex::new(start));
        let app = axum::Router::new().route("/add-checkpoint", axum::routing::post(add)).with_state((
            log,
            std::sync::Arc::new(key),
            last.clone(),
        ));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        (url, last)
    }

    #[tokio::test]
    async fn witnesses_cosign_each_new_tree_and_the_cosignatures_are_published_and_checked() {
        let db = crate::db::open_memory().await.unwrap();
        let wkey = fleetlayer_tlog::CosignerKey::from_seed("witness.example/w1", &[6; 32]).unwrap();
        let cosigner = wkey.cosigner();
        let plain = Audit::new(Some(b"k".to_vec()));
        let (url, last) = fake_witness(plain.verifier(), wkey, (0, [0; 32])).await;
        let audit = Audit::new(Some(b"k".to_vec()))
            .with_witnesses(vec![Witness { url: format!("{url}/"), key: cosigner.clone() }]);
        let client = reqwest::Client::new();
        for _ in 0..3 {
            audit.write(&db, "default", &entry(), 1).await.unwrap();
        }
        audit.log.witness(&db, &client).await;
        let (size, note) = audit.log.latest_witnessed(&db, 1, 100).await.unwrap().unwrap();
        assert_eq!(size, 3);
        assert_eq!(cosigner.cosigned(&Note::parse(&note).unwrap()), Some(1_765_000_000));
        // More rows: cosigned again, from the size it cosigned, with a consistency proof it checks.
        for _ in 0..4 {
            audit.write(&db, "default", &entry(), 1).await.unwrap();
        }
        audit.log.witness(&db, &client).await;
        assert_eq!(audit.log.latest_witnessed(&db, 1, 100).await.unwrap().unwrap().0, 7);
        assert_eq!(last.lock().unwrap().0, 7);
        // A node that needs two cosignatures gets the largest tree two configured witnesses cosigned, not the largest.
        let w2 = fleetlayer_tlog::CosignerKey::from_seed("witness.example/w2", &[7; 32]).unwrap().cosigner();
        sqlx::query("INSERT INTO audit_cosignatures (size, cosigner, key_id, sig, at) VALUES (3, ?, ?, x'00', 0)")
            .bind(&w2.name)
            .bind(w2.id as i64)
            .execute(&db)
            .await
            .unwrap();
        let two = Audit::new(Some(b"k".to_vec())).with_witnesses(vec![
            Witness { url: url.clone(), key: cosigner.clone() },
            Witness { url: url.clone(), key: w2 },
        ]);
        assert_eq!(two.log.latest_witnessed(&db, 2, 100).await.unwrap().unwrap().0, 3);
        assert!(two.log.latest_witnessed(&db, 3, 100).await.unwrap().is_none());
        // A witness that isn't configured doesn't count, and nothing past `within` is offered.
        assert!(audit.log.latest_witnessed(&db, 2, 100).await.unwrap().is_none());
        assert_eq!(audit.log.latest_witnessed(&db, 1, 6).await.unwrap().unwrap().0, 3);
        // A witness that cosigned a size this log has no cosignature for (a restored database) answers 409 with it,
        // and is asked again from there.
        audit.write(&db, "default", &entry(), 1).await.unwrap();
        let mut conn = db.acquire().await.unwrap();
        let root5 = audit.log.stored_root(&mut conn, 5).await.unwrap();
        drop(conn);
        *last.lock().unwrap() = (5, root5);
        sqlx::query("DROP TRIGGER audit_cosignatures_no_delete").execute(&db).await.unwrap();
        sqlx::query("DELETE FROM audit_cosignatures WHERE size = 7").execute(&db).await.unwrap();
        audit.log.witness(&db, &client).await;
        assert_eq!(audit.log.latest_witnessed(&db, 1, 100).await.unwrap().unwrap().0, 8);

        // Published with its cosignature.
        let dir = tempfile::tempdir().unwrap();
        audit.publish(&db, dir.path()).await.unwrap();
        let published = std::fs::read_to_string(dir.path().join(CHECKPOINT_FILE)).unwrap();
        assert_eq!(cosigner.cosigned(&Note::parse(&published).unwrap()), Some(1_765_000_000));

        // `audit verify` checks every cosignature against the tree, and says how far each witness got.
        let (report, ok) = verify(&audit, &db, Some(dir.path())).await.unwrap();
        assert!(ok, "{report:?}");
        assert!(report.iter().any(|l| l == "Witness witness.example/w1: cosigned the whole log"), "{report:?}");
        audit.write(&db, "default", &entry(), 1).await.unwrap();
        let (report, _) = verify(&audit, &db, None).await.unwrap();
        assert!(report.iter().any(|l| l == "Witness witness.example/w1: cosigned 8 of 9 rows"), "{report:?}");
        // A cosignature that doesn't match the tree is a problem.
        let forged = fleetlayer_tlog::CosignerKey::from_seed("witness.example/w1", &[9; 32]).unwrap();
        let bad = forged.cosign("x\n", 1);
        sqlx::query("INSERT INTO audit_cosignatures (size, cosigner, key_id, sig, at) VALUES (9, ?, ?, ?, 0)")
            .bind(&cosigner.name)
            .bind(cosigner.id as i64)
            .bind(&bad.sig)
            .execute(&db)
            .await
            .unwrap();
        let (report, ok) = verify(&audit, &db, None).await.unwrap();
        assert!(!ok && report.iter().any(|l| l.contains("cosignature of 9 rows doesn't match")), "{report:?}");
    }

    #[tokio::test]
    async fn a_witness_that_only_says_it_is_caught_up_is_still_behind_and_its_words_stay_out_of_errors() {
        let db = crate::db::open_memory().await.unwrap();
        let secret = "SECRET-FROM-AN-INTERNAL-SERVICE";
        // One answers 409 with the log's own size forever, one redirects, one answers far too much, one garbage.
        let app = axum::Router::new()
            .route("/liar/add-checkpoint", axum::routing::post(|| async { (axum::http::StatusCode::CONFLICT, "1\n") }))
            .route(
                "/redirect/add-checkpoint",
                axum::routing::post(|| async { axum::response::Redirect::temporary("/secret") }),
            )
            .route("/secret", axum::routing::any(move || async move { secret }))
            .route("/huge/add-checkpoint", axum::routing::post(|| async { "x".repeat(WITNESS_ANSWER_MAX + 1) }))
            .route("/garbage/add-checkpoint", axum::routing::post(move || async move { secret }))
            .route(
                "/teapot/add-checkpoint",
                axum::routing::post(move || async move { (axum::http::StatusCode::IM_A_TEAPOT, secret) }),
            );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        let names = ["liar", "redirect", "huge", "garbage", "teapot"];
        let ws = names
            .iter()
            .enumerate()
            .map(|(i, n)| Witness {
                url: format!("{base}/{n}"),
                key: fleetlayer_tlog::CosignerKey::from_seed(n, &[i as u8 + 1; 32]).unwrap().cosigner(),
            })
            .collect();
        let audit = Audit::new(Some(b"k".to_vec())).with_witnesses(ws);
        audit.write(&db, "default", &entry(), 1).await.unwrap();
        audit.log.witness(&db, &witness_client()).await;
        let st = audit.log.witness_state.lock().unwrap();
        for (k, s) in st.iter() {
            assert!(s.behind_since.is_some(), "{k} counts as behind");
            let e = s.error.clone().unwrap_or_default();
            assert!(!e.contains(secret) && !e.contains("xxxx"), "{k}: {e}");
        }
        let error =
            |n: &str| st.iter().find(|(k, _)| k.starts_with(&format!("{n}+"))).unwrap().1.error.clone().unwrap();
        assert!(error("redirect").contains("307"), "{}", error("redirect"));
        assert!(error("liar").contains("holds no cosignature"), "{}", error("liar"));
        assert!(error("huge").contains("larger than"), "{}", error("huge"));
        assert!(error("garbage").contains("isn't cosignature lines"), "{}", error("garbage"));
        assert!(error("teapot").contains("418"), "{}", error("teapot"));
    }

    #[tokio::test]
    async fn a_witness_that_stays_behind_makes_the_control_plane_degraded() {
        let db = crate::db::open_memory().await.unwrap();
        let key = fleetlayer_tlog::CosignerKey::from_seed("w", &[6; 32]).unwrap().cosigner();
        let audit = Audit::new(None).with_witnesses(vec![Witness { url: "http://127.0.0.1:9".into(), key }]);
        audit.write(&db, "default", &entry(), 1).await.unwrap();
        let client = reqwest::Client::builder().timeout(Duration::from_secs(2)).build().unwrap();
        audit.log.witness(&db, &client).await;
        assert!(audit.degraded().is_none(), "not yet: it has a while to catch up");
        audit.log.witness_state.lock().unwrap().values_mut().next().unwrap().behind_since =
            Some(std::time::Instant::now() - WITNESS_LAG);
        audit.log.witness(&db, &client).await;
        assert!(audit.degraded().unwrap().contains("witness w hasn't cosigned"), "{:?}", audit.degraded());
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
            let note = a.log.checkpoint(&db, size).await.unwrap().expect("every row signs a checkpoint");
            let (cp, _) = Checkpoint::open(&note, &a.verifier()).unwrap();
            assert_eq!((cp.size, cp.root), (size, reference.root(size).unwrap()));
        }
        let latest = a.log.latest_checkpoint(&db).await.unwrap().unwrap();
        let (cp, _) = Checkpoint::open(&latest, &a.verifier()).unwrap();
        assert_eq!(cp.size, 5);
        let proof = a.log.inclusion_proof(&db, 2, 5).await.unwrap();
        tree::verify_inclusion(2, 5, &row_entry(&rows[2]).unwrap().leaf(), &proof, &cp.root).unwrap();
        let old = Checkpoint::open(&a.log.checkpoint(&db, 3).await.unwrap().unwrap(), &a.verifier()).unwrap().0;
        let c = a.log.consistency_proof(&db, 3, 5).await.unwrap();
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
