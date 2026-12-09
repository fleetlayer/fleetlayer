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

use fleetlayer_tlog::{KeyLeaf, NoteSigner, Receipt};
use sqlx::SqliteConnection;

use crate::db::now_ms;
use crate::tlog::{Log, Tables};

/// The key log's tables (migration `key_log`).
pub const TABLES: Tables = Tables { rows: "key_log", hashes: "key_hashes", cosignatures: "key_cosignatures" };
/// What the key log's key is derived from, with the key file's secret: not the audit log's domain, so one secret
/// gives the two logs different keys.
const DOMAIN: &[u8] = b"fleetlayer-key-log-key/1\0";
/// Its checkpoints' origin starts with this, then 16 hex digits of its public key's SHA-256.
pub const ORIGIN_PREFIX: &str = "fleetlayer-keys/";
/// What the key is derived from when no key file is given: public, so anyone could sign such checkpoints.
const UNKEYED: &[u8] = b"fleetlayer-key-log-unkeyed";

/// The key log's signer, from the secret in `key_log_key_file` (or none).
pub fn signer(key: Option<&[u8]>) -> NoteSigner {
    crate::tlog::log_signer(DOMAIN, ORIGIN_PREFIX, UNKEYED, key)
}

/// A key log with the key derived from `key`.
pub fn new(key: Option<&[u8]>) -> Log {
    Log::new("key", TABLES, signer(key))
}

static LOG: OnceLock<Log> = OnceLock::new();
/// Wakes [`run`] when a leaf is appended, so the witnesses cosign it within seconds rather than at the next minute:
/// nodes take a record only once a witnessed checkpoint holds it.
static APPENDED: tokio::sync::Notify = tokio::sync::Notify::const_new();
/// How long [`run`] waits after a wake for the record's transaction to commit and for others to land with it.
const SETTLE: std::time::Duration = std::time::Duration::from_secs(2);

/// Set the control plane's key log, once, when it starts (its key, anchor folder and witnesses from `control.yaml`).
pub fn configure(log: Log) -> anyhow::Result<()> {
    LOG.set(log).map_err(|_| anyhow::anyhow!("the key log is configured already"))
}

/// The control plane's key log: the one [`configure`] set, or an unkeyed one with no witnesses (tests, tools).
pub fn log() -> &'static Log {
    LOG.get_or_init(|| new(None))
}

/// Log `leaf` in the transaction `conn` holds, which takes the record it stands for, and return the receipt that
/// proves it's in the log: refused when the stored tree no longer matches what the log signed, and when the log
/// already has a leaf for that record (one record, one leaf: a second would be a fork).
pub async fn append(conn: &mut SqliteConnection, leaf: &KeyLeaf) -> anyhow::Result<Receipt> {
    append_to(log(), conn, leaf).await
}

/// [`append`] to `log`.
pub async fn append_to(log: &Log, conn: &mut SqliteConnection, leaf: &KeyLeaf) -> anyhow::Result<Receipt> {
    let bytes = leaf.encode().map_err(|e| anyhow::anyhow!(e))?;
    let appended = log.append_leaf(conn, fleetlayer_tlog::tree::leaf_hash(&bytes)).await?;
    if let Some(row) = appended.mismatch {
        anyhow::bail!(
            "the key log's stored tree doesn't match what row {row} signed, so it takes nothing more until that's \
             looked into"
        );
    }
    let size = appended.index + 1;
    sqlx::query("INSERT INTO key_log (seq, kind, subject, record_seq, hash, at, sig) VALUES (?, ?, ?, ?, ?, ?, ?)")
        .bind(size as i64)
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

/// Configure the key log from `control.yaml` (its key, read from `key_log_key_file`, anchors and witnesses) and start
/// its loop: refused with witnesses but no key file, since without its own key anyone could sign checkpoints for this
/// log and send witnesses another history first, and with no key file when `key_log_required` is set (hosted cells).
pub fn start(key: Option<Vec<u8>>, settings: &crate::settings::Settings, db: crate::db::Db) -> anyhow::Result<()> {
    let witnesses = settings.key_log_witnesses()?;
    check_key(key.is_some(), settings, &witnesses)?;
    if key.is_none() {
        tracing::warn!("no key_log_key_file: the key log's checkpoints are signed with a public key, not a secret one");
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

/// Have the witnesses cosign the key log's newest checkpoint and publish it to its anchor folder: every minute, and a
/// moment after each append ([`APPENDED`]).
pub async fn run(db: crate::db::Db) {
    let client = crate::tlog::witness_client();
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(60));
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            () = APPENDED.notified() => tokio::time::sleep(SETTLE).await,
        }
        let l = log();
        l.witness_and_publish(&db, &client, l.anchors(), async |dir| l.publish(&db, dir).await).await;
    }
}

#[cfg(test)]
mod tests {
    use fleetlayer_tlog::key_leaf::Kind;

    use super::*;

    fn leaf(kind: Kind, subject: &str, seq: u64, c: char) -> KeyLeaf {
        KeyLeaf { kind, subject: subject.into(), seq, hash: c.to_string().repeat(64) }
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
        assert!(e.contains("already"), "{e}");
    }

    #[tokio::test]
    async fn the_key_log_takes_nothing_while_its_stored_tree_doesnt_match_what_it_signed() {
        let db = crate::db::open_memory().await.unwrap();
        let log = new(None);
        let mut tx = db.begin().await.unwrap();
        append_to(&log, &mut tx, &leaf(Kind::Root, "fr_x", 1, 'a')).await.unwrap();
        tx.commit().await.unwrap();
        // Written past the log, as someone with the database file could: a different hash for the leaf.
        sqlx::query("DROP TRIGGER key_hashes_no_update").execute(&db).await.unwrap();
        sqlx::query("UPDATE key_hashes SET hash = zeroblob(32) WHERE idx = 0").execute(&db).await.unwrap();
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
