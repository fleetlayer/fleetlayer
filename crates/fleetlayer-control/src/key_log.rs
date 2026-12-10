//! The key transparency log (sc-9497): every record that says who may speak for whom (a link of a person's device
//! chain, a version of a tenant's signed policy, a version of the plane root) is logged as a
//! [`fleetlayer_tlog::KeyLeaf`] in a Merkle tree of its own, with its own key, published checkpoints and witnesses.
//! A plane that showed two people two different versions of one record would have to log both, and the witnesses'
//! cosignatures make it show everyone one tree; clients (sc-9497's next steps) check a record against a witnessed
//! checkpoint before trusting it.
//!
//! It shares the audit log's tree, checkpoint, witness and publishing code ([`crate::tlog::Log`]) with tables, a key
//! domain and an origin of its own, so neither log's checkpoint can ever verify as the other's, even with one key
//! file. Unlike the audit log, which writes past a stored tree that no longer matches what it signed (it must never
//! stop recording decisions), the key log refuses to append: a record whose log entry can't be trusted isn't taken.
//!
//! [`append`] runs in the transaction that takes the record, so a record is taken only with its leaf and a leaf is
//! logged only for a record taken; the receipt it returns goes back in that request's answer.

use std::sync::OnceLock;

use fleetlayer_tlog::key_leaf::Marked;
use fleetlayer_tlog::{KeyLeaf, NoteSigner, Receipt};
use sqlx::SqliteConnection;

use crate::db::now_ms;
use crate::tlog::{Log, Tables};

/// The key log's tables (migration `key_log_v2`; version 1's `key_log` tables are only read, by [`rebuild`]).
pub const TABLES: Tables =
    Tables { rows: "key_leaves", hashes: "key_leaf_hashes", cosignatures: "key_leaf_cosignatures" };
/// Its checkpoints' origin starts with this, then 16 hex digits of its public key's SHA-256.
pub const ORIGIN_PREFIX: &str = fleetlayer_tlog::key_leaf::ORIGIN_PREFIX;
/// What the key is derived from when no key file is given: public, so anyone could sign such checkpoints.
const UNKEYED: &[u8] = b"fleetlayer-key-log-unkeyed";

/// The key log's signer, from the secret in `key_log_key_file` (or none).
pub fn signer(key: Option<&[u8]>) -> NoteSigner {
    crate::tlog::log_signer(fleetlayer_tlog::key_leaf::KEY_DOMAIN, ORIGIN_PREFIX, UNKEYED, key)
}

/// A key log with the key derived from `key`.
pub fn new(key: Option<&[u8]>) -> Log {
    Log::new("key", TABLES, signer(key))
}

static LOG: OnceLock<Log> = OnceLock::new();
/// Wakes [`run`] when a leaf is appended, so the witnesses cosign it within seconds (or a minute after the last round,
/// at most) rather than at the next tick: nodes take a record only once a witnessed checkpoint holds it.
static APPENDED: tokio::sync::Notify = tokio::sync::Notify::const_new();
/// How long [`run`] waits after a wake for the record's transaction to commit and for others to land with it.
const SETTLE: std::time::Duration = std::time::Duration::from_secs(2);

/// Set the control plane's key log, once, when it starts (its key, anchor folder and witnesses from `control.yaml`).
pub fn configure(log: Log) -> anyhow::Result<()> {
    LOG.set(log).map_err(|_| anyhow::anyhow!("the key log is configured already"))
}

/// The control plane's key log: the one [`configure`] set, or an unkeyed one with no witnesses (tools). Tests get a
/// keyed one, as a configured plane has: no admin can vouch for the unkeyed key.
pub fn log() -> &'static Log {
    LOG.get_or_init(|| new(cfg!(test).then_some(b"a test plane's key log key".as_slice())))
}

/// Log `leaf` in the transaction `conn` holds, which takes the record it stands for, and return the receipt that
/// proves it's in the log: refused when the stored tree no longer matches what the log signed, when the log already
/// has a leaf for that record (one record, one leaf: a second would be a fork), and when its subject has leaves and
/// this one isn't the next (nodes take a record only as its subject's newest, and read a gap as the plane hiding one).
///
/// Nothing is taken until version 1's rows are all logged again ([`rebuild`], at start, in the background; a
/// plane that never had them is marked so by its migration): a record taken meanwhile would go in ahead of its
/// subject's older rows and leave a gap for good.
pub async fn append(conn: &mut SqliteConnection, leaf: &KeyLeaf) -> anyhow::Result<Receipt> {
    append_to(log(), conn, leaf).await
}

/// [`append`] to `log`.
pub async fn append_to(log: &Log, conn: &mut SqliteConnection, leaf: &KeyLeaf) -> anyhow::Result<Receipt> {
    if !rebuilt(&mut *conn).await? {
        anyhow::bail!(
            "the key log is still logging version 1's leaves again (or that failed at start: see the control plane's \
             log), so it takes no new record yet"
        );
    }
    // What goes in late goes in first, each with its marker (sc-11949): a record taken before that would leave a
    // backfill after an ordinary leaf, which the monitor reports as history logged late.
    let m = markers(&mut *conn).await?;
    if m.transition == "pending" || !m.backfill_closed {
        anyhow::bail!(
            "the key log is still logging what it logs late, with its markers (or that failed at start: see the \
             control plane's log), so it takes no new record yet"
        );
    }
    put(log, conn, leaf, false).await
}

/// Where a plane's log stands with markers (`key_log_markers`, sc-11949).
struct Markers {
    /// `pending` (a log older than markers, its block not written yet), `written` or `none`.
    transition: String,
    /// Backfill can't happen any more: a head with no leaf is refused.
    backfill_closed: bool,
}

async fn markers<'e>(db: impl sqlx::SqliteExecutor<'e>) -> sqlx::Result<Markers> {
    let (transition, closed): (String, Option<i64>) =
        sqlx::query_as("SELECT transition, backfill_closed_at FROM key_log_markers").fetch_one(db).await?;
    Ok(Markers { transition, backfill_closed: closed.is_some() })
}

/// Append `leaf` with its marker saying it went in as `what`, marker first, in `conn`'s transaction: never one
/// without the other.
async fn put_marked(
    conn: &mut SqliteConnection,
    what: Marked,
    leaf: &KeyLeaf,
    rebuilding: bool,
) -> anyhow::Result<Receipt> {
    let m = fleetlayer_tlog::key_leaf::marker(what, leaf).map_err(|e| anyhow::anyhow!(e))?;
    put(log(), conn, &m, rebuilding).await?;
    put(log(), conn, leaf, rebuilding).await
}

/// Log one of version 1's rows again ([`rebuild`]): as [`append_to`], but before the log is marked rebuilt, and
/// taking a subject's record past a gap version 1 left (never one at or below its newest).
pub(crate) async fn append_rebuilt(conn: &mut SqliteConnection, leaf: &KeyLeaf) -> anyhow::Result<Receipt> {
    put(log(), conn, leaf, true).await
}

async fn put(log: &Log, conn: &mut SqliteConnection, leaf: &KeyLeaf, rebuilding: bool) -> anyhow::Result<Receipt> {
    let bytes = leaf.encode().map_err(|e| anyhow::anyhow!(e))?;
    let last: Option<i64> = sqlx::query_scalar("SELECT MAX(record_seq) FROM key_leaves WHERE kind = ? AND subject = ?")
        .bind(leaf.kind.name())
        .bind(&leaf.subject)
        .fetch_one(&mut *conn)
        .await?;
    let seq = i64::try_from(leaf.seq).ok();
    if let Some(last) = last
        && (if rebuilding { seq.is_none_or(|s| s <= last) } else { seq != last.checked_add(1) })
    {
        anyhow::bail!(
            "the key log's newest {} {} is {last}, so it takes {} next, not {}",
            leaf.kind.name(),
            leaf.subject,
            last + 1,
            leaf.seq
        );
    }
    let appended = log.append_leaf(conn, fleetlayer_tlog::tree::leaf_hash(&bytes)).await?;
    if let Some(row) = appended.mismatch {
        anyhow::bail!(
            "the key log's stored tree doesn't match what row {row} signed, so it takes nothing more until that's \
             looked into"
        );
    }
    let size = appended.index + 1;
    sqlx::query(
        "INSERT INTO key_leaves (seq, root, kind, subject, record_seq, hash, at, sig) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(size as i64)
    .bind(&leaf.root)
    .bind(leaf.kind.name())
    .bind(&leaf.subject)
    .bind(leaf.seq as i64)
    .bind(&leaf.hash)
    .bind(now_ms())
    .bind(&appended.sig)
    .execute(&mut *conn)
    .await
    .map_err(|e| match e.as_database_error() {
        Some(d) if d.is_unique_violation() => {
            anyhow::anyhow!("the key log has {} {} {} already", leaf.kind.name(), leaf.subject, leaf.seq)
        }
        _ => e.into(),
    })?;
    let root = log.stored_root(conn, size).await?;
    let note = log.checkpoint_of(size, root).note(&log.verifier(), &appended.sig);
    anyhow::ensure!(note.verified_by(&log.verifier()), "the key log's new checkpoint doesn't verify");
    let proof = log.inclusion_proof(&mut *conn, appended.index, size).await?;
    APPENDED.notify_one();
    Ok(Receipt::new(appended.index, note.to_string(), &proof))
}

/// Whether `kind`'s `subject` has a leaf: any, or the one for record `seq`.
async fn has_leaf<'e>(
    db: impl sqlx::SqliteExecutor<'e>,
    kind: &str,
    subject: &str,
    seq: Option<i64>,
) -> sqlx::Result<bool> {
    let found: Option<i64> = sqlx::query_scalar(
        "SELECT seq FROM key_leaves WHERE kind = ? AND subject = ? AND (? IS NULL OR record_seq = ?) LIMIT 1",
    )
    .bind(kind)
    .bind(subject)
    .bind(seq)
    .bind(seq)
    .fetch_optional(db)
    .await?;
    Ok(found.is_some())
}

/// Whether version 1's rows have all been logged again (`rebuild`).
async fn rebuilt<'e>(db: impl sqlx::SqliteExecutor<'e>) -> sqlx::Result<bool> {
    let done: Option<i64> = sqlx::query_scalar("SELECT rows FROM key_log_rebuilt").fetch_optional(db).await?;
    Ok(done.is_some())
}

/// Whether the audit log names `verb` on `target` already: a run cut short between the entry and its leaf wrote it.
async fn audited(db: &crate::db::Db, verb: &str, target: &str) -> sqlx::Result<bool> {
    let found: Option<i64> = sqlx::query_scalar("SELECT seq FROM audit_log WHERE verb = ? AND target = ? LIMIT 1")
        .bind(verb)
        .bind(target)
        .fetch_optional(db)
        .await?;
    Ok(found.is_some())
}

/// Give a leaf, once, to each chain head taken before the key log existed: the plane root's newest version and each
/// tenant's newest signed policy version, when that root or tenant has no leaf at all. Nodes prove only heads (a
/// head's hash binds every version before it), so a plane from before the log gets provable heads without a gap. A
/// subject that has any leaf is never backfilled, so nothing goes in later than it was taken once logging began. Each
/// is named in the audit log (`key_log.backfill`), so the owner's monitor reports it as backfilled, not as taken.
pub async fn backfill(app: &crate::App) -> anyhow::Result<Vec<KeyLeaf>> {
    use fleetlayer_tlog::key_leaf::Kind;
    let closed = markers(&app.db).await?.backfill_closed;
    let mut heads = vec![];
    if let Some(s) = crate::plane_root::state(&app.db).await.map_err(|e| anyhow::anyhow!(e))? {
        heads.push(KeyLeaf {
            root: s.root.clone(),
            kind: Kind::Root,
            subject: s.root.clone(),
            seq: s.version,
            hash: s.hash.clone(),
        });
    }
    let tenants: Vec<String> =
        sqlx::query_scalar("SELECT DISTINCT tenant FROM signed_policies ORDER BY tenant").fetch_all(&app.db).await?;
    for t in tenants {
        if let Some(p) = crate::signed_policy::newest(&app.db, &t).await? {
            heads.push(KeyLeaf {
                root: p.root.clone(),
                kind: Kind::Policy,
                subject: t,
                seq: p.version,
                hash: p.hash(),
            });
        }
    }
    let mut done = vec![];
    for leaf in heads {
        if has_leaf(&app.db, leaf.kind.name(), &leaf.subject, None).await? {
            continue;
        }
        // Once backfill is closed, a head with no leaf wasn't taken before the log: it's a record the log never got,
        // or one hidden, so it isn't logged as late (sc-11949).
        if closed {
            anyhow::bail!(
                "{} {} has no leaf in the key log, and backfill closed once this plane logged its first record as \
                 taken: it's left out rather than logged as one taken before the log",
                leaf.kind.name(),
                leaf.subject
            );
        }
        // The audit entry first, and the leaf only once it's written: an entry whose leaf a crash kept out is seen as
        // such, whereas a backfilled leaf without its entry would pass for one logged as it was taken.
        let entry = crate::audit::Entry {
            decision: "changed".into(),
            subject: "control-plane".into(),
            verb: "key_log.backfill".into(),
            target: format!("{}:{}:{}", leaf.kind.name(), leaf.subject, leaf.seq),
            reason: format!("logged at start, taken before the key log existed (hash {})", leaf.hash),
        };
        if !audited(&app.db, &entry.verb, &entry.target).await? {
            app.audit.record(&app.db, crate::db::DEFAULT_TENANT, entry).await.map_err(|e| {
                anyhow::anyhow!("key log backfill: the audit entry wasn't written, so nothing was backfilled: {e}")
            })?;
        }
        let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
        if has_leaf(&mut *tx, leaf.kind.name(), &leaf.subject, None).await? {
            continue;
        }
        put_marked(&mut tx, Marked::Backfill, &leaf, false).await?;
        tx.commit().await?;
        tracing::warn!(kind = leaf.kind.name(), subject = %leaf.subject, seq = leaf.seq, "key log: backfilled a head taken before the log existed");
        done.push(leaf);
    }
    Ok(done)
}

/// Log version 1's rows (`key_log`, whose leaves named their records in the clear) into this log, once, in their
/// order, with the root's ID now as their salt (sc-11064). Each is named in the audit log (`key_log.rebuild`) before
/// its leaf is written (once: a run cut short between the two doesn't write it again), and a row that has its leaf
/// already is skipped, so a run cut short goes on where it stopped; nothing else is logged until it's done
/// ([`append_to`]). A gap version 1 left between a subject's rows is kept as it was. `key_log_rebuilt` marks it done,
/// after which it never runs again. Waits while the plane has no root and
/// version 1 has rows: nothing to salt them with yet.
pub async fn rebuild(app: &crate::App) -> anyhow::Result<u64> {
    use fleetlayer_tlog::key_leaf::Kind;
    let done: Option<i64> = sqlx::query_scalar("SELECT rows FROM key_log_rebuilt").fetch_optional(&app.db).await?;
    if done.is_some() {
        return Ok(0);
    }
    let rows: Vec<(i64, String, String, i64, String)> =
        sqlx::query_as("SELECT seq, kind, subject, record_seq, hash FROM key_log ORDER BY seq")
            .fetch_all(&app.db)
            .await?;
    let root = crate::plane_root::state(&app.db).await.map_err(|e| anyhow::anyhow!(e))?.map(|s| s.root);
    let Some(root) = root.or_else(|| rows.is_empty().then(String::new)) else {
        tracing::info!("key log: version 1's leaves wait for the fleet key before they're logged again");
        return Ok(0);
    };
    // A log older than markers is rebuilt as it began, and its transition names every rebuilt leaf.
    let marked = markers(&app.db).await?.transition != "pending";
    let mut logged = 0;
    for (old, kind, subject, seq, hash) in &rows {
        let leaf = KeyLeaf {
            root: root.clone(),
            kind: Kind::parse(kind).map_err(|e| anyhow::anyhow!(e))?,
            subject: subject.clone(),
            seq: u64::try_from(*seq)?,
            hash: hash.clone(),
        };
        if has_leaf(&app.db, kind, subject, Some(*seq)).await? {
            continue;
        }
        let entry = crate::audit::Entry {
            decision: "changed".into(),
            subject: "control-plane".into(),
            verb: "key_log.rebuild".into(),
            target: format!("{kind}:{subject}:{seq}"),
            reason: format!("version 1's leaf {old} logged again with its subject hidden (hash {hash})"),
        };
        if !audited(&app.db, &entry.verb, &entry.target).await? {
            app.audit
                .record(&app.db, crate::db::DEFAULT_TENANT, entry)
                .await
                .map_err(|e| anyhow::anyhow!("key log rebuild: the audit entry wasn't written, so it stopped: {e}"))?;
        }
        let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
        if has_leaf(&mut *tx, kind, subject, Some(*seq)).await? {
            continue;
        }
        if marked {
            put_marked(&mut tx, Marked::Rebuild, &leaf, true).await?;
        } else {
            append_rebuilt(&mut tx, &leaf).await?;
        }
        tx.commit().await?;
        logged += 1;
    }
    sqlx::query("INSERT INTO key_log_rebuilt (one, rows, at) VALUES (1, ?, ?) ON CONFLICT DO NOTHING")
        .bind(rows.len() as i64)
        .bind(now_ms())
        .execute(&app.db)
        .await?;
    if !rows.is_empty() {
        tracing::warn!(
            rows = rows.len(),
            logged,
            "key log: version 1's leaves logged again, with their subjects hidden"
        );
    }
    Ok(logged)
}

/// Give a log older than markers its one transition block (sc-11949), once: a [`fleetlayer_tlog::key_leaf::transition`]
/// leaf, then a late marker for every leaf the audit log says went in late (`key_log.backfill`) or again
/// (`key_log.rebuild`), in the log's order, all in one transaction so nothing comes between them. A log with nothing
/// to name gets none. Returns how many it named.
pub async fn transition(app: &crate::App) -> anyhow::Result<usize> {
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    if markers(&mut *tx).await?.transition != "pending" {
        return Ok(0);
    }
    let entries: Vec<(String, String)> = sqlx::query_as(
        "SELECT verb, target FROM audit_log WHERE verb IN ('key_log.backfill', 'key_log.rebuild') ORDER BY seq",
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut late: Vec<(i64, KeyLeaf)> = vec![];
    for (verb, target) in entries {
        let what = if verb == "key_log.backfill" { Marked::Backfill } else { Marked::Rebuild };
        // `kind:subject:seq`: no kind holds a `:`, and the seq is the last part.
        let Some((kind, rest)) = target.split_once(':') else { continue };
        let Some((subject, seq)) = rest.rsplit_once(':') else { continue };
        let Ok(seq) = seq.parse::<i64>() else { continue };
        // An entry whose leaf a crash kept out has nothing to mark.
        let row: Option<(i64, String, String)> =
            sqlx::query_as("SELECT seq, root, hash FROM key_leaves WHERE kind = ? AND subject = ? AND record_seq = ?")
                .bind(kind)
                .bind(subject)
                .bind(seq)
                .fetch_optional(&mut *tx)
                .await?;
        let Some((index, root, hash)) = row else { continue };
        let leaf = KeyLeaf {
            root,
            kind: fleetlayer_tlog::key_leaf::Kind::parse(kind).map_err(|e| anyhow::anyhow!(e))?,
            subject: subject.to_string(),
            seq: u64::try_from(seq)?,
            hash,
        };
        let m = fleetlayer_tlog::key_leaf::marker(what, &leaf).map_err(|e| anyhow::anyhow!(e))?;
        if !late.iter().any(|(_, l)| *l == m) {
            late.push((index, m));
        }
    }
    late.sort_by_key(|(index, _)| *index);
    let named = late.len();
    let state = if late.is_empty() { "none" } else { "written" };
    if !late.is_empty() {
        let opaque: Vec<_> =
            late.iter().map(|(_, m)| m.opaque()).collect::<Result<_, _>>().map_err(|e| anyhow::anyhow!(e))?;
        let root = late[0].1.root.clone();
        put(log(), &mut tx, &fleetlayer_tlog::key_leaf::transition(&root, &opaque), false).await?;
        for (_, m) in &late {
            put(log(), &mut tx, m, false).await?;
        }
    }
    sqlx::query("UPDATE key_log_markers SET transition = ?").bind(state).execute(&mut *tx).await?;
    tx.commit().await?;
    if named > 0 {
        tracing::warn!(
            named,
            "key log: named the leaves it logged late or again before markers, in one transition block"
        );
    }
    Ok(named)
}

/// Close backfill for good once version 1's leaves are logged again and the heads taken before the log are (run
/// after [`backfill`] at start): from then on, a head with no leaf is refused, and the log takes new records.
pub async fn close_backfill(app: &crate::App) -> anyhow::Result<()> {
    if rebuilt(&app.db).await? {
        sqlx::query("UPDATE key_log_markers SET backfill_closed_at = ? WHERE backfill_closed_at IS NULL")
            .bind(now_ms())
            .execute(&app.db)
            .await?;
    }
    Ok(())
}

/// Said at start and on health when the control plane has no `key_log_key_file`.
const UNKEYED_WARNING: &str = "no key_log_key_file: the key log's checkpoints are signed with a key anyone can derive, \
                               so no admin can vouch for it and nodes don't check signed records against the log: give \
                               the control plane a key_log_key_file (docs/access-control.md, \"The key transparency log\")";
static UNKEYED_STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// For the control plane's health warnings: it started with no key file of its own for the key log.
pub fn warnings() -> Vec<String> {
    if UNKEYED_STARTED.load(std::sync::atomic::Ordering::Relaxed) { vec![UNKEYED_WARNING.into()] } else { vec![] }
}

/// Configure the key log from `control.yaml` (its key, read from `key_log_key_file`, anchors and witnesses) and start
/// its loop: refused with witnesses but no key file, since without its own key anyone could sign checkpoints for this
/// log and send witnesses another history first, and with no key file when `key_log_required` is set (hosted cells).
pub fn start(key: Option<Vec<u8>>, settings: &crate::settings::Settings, db: crate::db::Db) -> anyhow::Result<()> {
    let witnesses = settings.key_log_witnesses()?;
    check_key(key.is_some(), settings, &witnesses)?;
    if key.is_none() {
        tracing::warn!("{UNKEYED_WARNING}");
        UNKEYED_STARTED.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    configure(new(key.as_deref()).with_anchors(settings.key_log_anchor_dir.clone()).with_witnesses(witnesses))?;
    tokio::spawn(run(db));
    Ok(())
}

/// Refuse a key log with no key of its own where that can't be allowed: with witnesses, or with `key_log_required`.
fn check_key(
    keyed: bool,
    settings: &crate::settings::Settings,
    witnesses: &[crate::audit::Witness],
) -> anyhow::Result<()> {
    anyhow::ensure!(
        keyed || !settings.key_log_required,
        "key_log_required is set but there's no key_log_key_file: without its own key, anyone could sign checkpoints \
         for the key log"
    );
    anyhow::ensure!(
        keyed || witnesses.is_empty(),
        "key_log_witnesses needs key_log_key_file: without its own key, anyone can sign checkpoints for this log and \
         send witnesses another history first"
    );
    Ok(())
}

/// The least time between two cosigning rounds: the published witness list promises at most one checkpoint a minute
/// (`qpd` 1440), and witnesses may refuse a log that sends more.
const MIN_GAP: std::time::Duration = std::time::Duration::from_secs(60);

/// Have the witnesses cosign the key log's newest checkpoint and publish it to its anchor folder: every minute, and a
/// moment after each append ([`APPENDED`]), but never twice within [`MIN_GAP`].
pub async fn run(db: crate::db::Db) {
    let client = crate::tlog::witness_client();
    let mut tick = tokio::time::interval(MIN_GAP);
    let mut last: Option<tokio::time::Instant> = None;
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            () = APPENDED.notified() => tokio::time::sleep(SETTLE).await,
        }
        if let Some(wait) = last.map(|at| at + MIN_GAP).filter(|next| *next > tokio::time::Instant::now()) {
            tokio::time::sleep_until(wait).await;
        }
        last = Some(tokio::time::Instant::now());
        let l = log();
        l.witness_and_publish(&db, &client, l.anchors(), async |dir| l.publish(&db, dir).await).await;
        tick.reset();
    }
}

#[cfg(test)]
mod tests {
    use fleetlayer_tlog::key_leaf::Kind;

    use super::*;

    /// A cell's provisioner derives the key log's verifier from the secret with fleetlayer-tlog alone, before the
    /// control plane exists: it must be the key the control plane then signs with.
    /// A control plane with no key_log_key_file signs with a key derived from a public value: no binding vouches
    /// for it.
    #[test]
    fn the_unkeyed_log_key_is_the_one_no_binding_vouches_for() {
        assert_eq!(signer(None).verifier().to_string(), fleetlayer_plane::key_log::UNKEYED_KEY);
    }

    #[test]
    fn the_shared_derivation_is_the_key_the_plane_signs_with() {
        let ours = signer(Some(b"a cell's secret")).verifier();
        let shared = fleetlayer_tlog::key_leaf::log_signer(b"a cell's secret").verifier();
        assert_eq!(ours.to_string(), shared.to_string());
        assert!(ours.name.starts_with(ORIGIN_PREFIX), "{}", ours.name);
    }

    fn leaf(kind: Kind, subject: &str, seq: u64, c: char) -> KeyLeaf {
        KeyLeaf { root: "fr_x".into(), kind, subject: subject.into(), seq, hash: c.to_string().repeat(64) }
    }

    #[tokio::test]
    async fn a_leaf_is_logged_in_its_records_transaction_with_a_receipt_that_verifies() {
        let db = crate::db::open_memory().await.unwrap();
        let log = new(Some(b"secret"));
        let mut receipts = vec![];
        for (i, l) in [
            leaf(Kind::Root, "fr_x", 1, 'a'),
            leaf(Kind::Policy, "default", 1, 'b'),
            leaf(Kind::ChainLink, "fc_y", 1, 'c'),
        ]
        .into_iter()
        .enumerate()
        {
            let mut tx = db.begin().await.unwrap();
            let r = append_to(&log, &mut tx, &l).await.unwrap();
            tx.commit().await.unwrap();
            assert_eq!(r.index, i as u64);
            r.verify(&l.encode().unwrap(), &log.verifier()).unwrap();
            receipts.push(r);
        }
        assert!(receipts[2].checkpoint.starts_with(ORIGIN_PREFIX), "{}", receipts[2].checkpoint);

        // Rolled back with its record: nothing logged.
        let mut tx = db.begin().await.unwrap();
        append_to(&log, &mut tx, &leaf(Kind::Policy, "default", 2, 'd')).await.unwrap();
        tx.rollback().await.unwrap();
        assert_eq!(log.rows(&db).await.unwrap(), 3);

        // One record, one leaf: a second hash for policy default 1 is refused.
        let mut tx = db.begin().await.unwrap();
        let e = append_to(&log, &mut tx, &leaf(Kind::Policy, "default", 1, 'e')).await.unwrap_err().to_string();
        assert!(e.contains("takes 2 next"), "{e}");
        drop(tx);

        // A subject's records go in one after another: no gap, never one twice.
        let mut tx = db.begin().await.unwrap();
        let e = append_to(&log, &mut tx, &leaf(Kind::Policy, "default", 3, 'f')).await.unwrap_err().to_string();
        assert!(e.contains("takes 2 next, not 3"), "{e}");
        append_to(&log, &mut tx, &leaf(Kind::Policy, "default", 2, 'f')).await.unwrap();
        // A subject's first leaf may be any record (a head taken before the log, backfilled).
        append_to(&log, &mut tx, &leaf(Kind::Policy, "other", 7, '7')).await.unwrap();
        tx.commit().await.unwrap();
    }

    #[tokio::test]
    async fn the_key_log_takes_nothing_while_its_stored_tree_doesnt_match_what_it_signed() {
        let db = crate::db::open_memory().await.unwrap();
        let log = new(None);
        let mut tx = db.begin().await.unwrap();
        append_to(&log, &mut tx, &leaf(Kind::Root, "fr_x", 1, 'a')).await.unwrap();
        tx.commit().await.unwrap();
        // Written past the log, as someone with the database file could: a different hash for the leaf.
        sqlx::query("DROP TRIGGER key_leaf_hashes_no_update").execute(&db).await.unwrap();
        sqlx::query("UPDATE key_leaf_hashes SET hash = zeroblob(32) WHERE idx = 0").execute(&db).await.unwrap();
        let mut tx = db.begin().await.unwrap();
        let e = append_to(&log, &mut tx, &leaf(Kind::Root, "fr_x", 2, 'b')).await.unwrap_err().to_string();
        assert!(e.contains("doesn't match"), "{e}");
        assert!(log.degraded().is_some());
    }

    #[test]
    fn a_plane_that_requires_a_keyed_key_log_wont_start_without_one() {
        let mut s = crate::settings::Settings::default();
        check_key(false, &s, &[]).unwrap();
        s.key_log_required = true;
        let e = check_key(false, &s, &[]).unwrap_err().to_string();
        assert!(e.contains("key_log_required"), "{e}");
        check_key(true, &s, &[]).unwrap();
    }

    #[test]
    fn the_key_log_and_the_audit_log_never_share_a_key_or_an_origin() {
        let k = signer(Some(b"one secret"));
        let a = crate::audit::log_signer(Some(b"one secret"));
        let (k, a) = (k.verifier(), a.verifier());
        assert_ne!(k.name, a.name);
        assert!(k.name.starts_with(ORIGIN_PREFIX) && a.name.starts_with("fleetlayer-audit/"));
        assert_ne!(k.key.to_bytes(), a.key.to_bytes());
    }
}
