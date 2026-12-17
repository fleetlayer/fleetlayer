//! Audit-log retention (sc-12069): rows older than `audit_retention_days` are pruned, up to a horizon.
//!
//! - The horizon is the newest pruned position S: row S itself stays, with its leaf and its signature on the tree at
//!   size S, and every one of the tree's hashes (audit_hashes) stays. `audit verify` starts from the tree at size S−1,
//!   rebuilt from those hashes, and checks row S and every row after it as before (`super::verify`).
//! - Only rows someone outside has seen are pruned: up to the size of the latest checkpoint published to the anchor
//!   folder or cosigned by a witness. With neither, pruning goes ahead and `audit verify` says the pruned rows were
//!   never committed outside this database.
//! - Each prune writes its own row ([`DECISION`], target [`target`]), after S, so the log, its anchors and its
//!   witnesses cover it like any recent row; a horizon with no such row is one of verify's problems. The horizon is
//!   also written to the anchor folder (`horizons/<S>`), a second copy beside the published checkpoints.
//! - With `audit_archive_dir`, the rows go there first, one gzip file of JSON lines per prune (mode 0600), and a write
//!   that fails stops the prune. They hold everything the rows held.
//! - The tables stay append-only: SQL triggers refuse any update, a horizon that doesn't move forward, and a delete of a
//!   row at or above the horizon (migration 0141).

use super::*;

/// The shortest retention a settings file may give, so a typo can't empty the log. Longer than the anchor's hourly
/// history and a witness's lag, so every pruned row was published or cosigned first.
pub const MIN_DAYS: u32 = 30;
/// A prune's own row: its decision.
pub const DECISION: &str = "pruned";
/// Rows deleted at a time, with a pause between batches so writers aren't held up.
const BATCH: i64 = 2000;
const PAUSE: std::time::Duration = std::time::Duration::from_millis(50);
/// The anchor folder's horizons: one file per horizon, never overwritten.
pub const HORIZON_DIR: &str = "horizons";

/// A prune's own row: its target, naming the horizon it set.
pub fn target(seq: u64) -> String {
    format!("audit-horizon:{seq}")
}

/// How long rows are kept, and where pruned ones go first.
#[derive(Clone, Debug)]
pub struct Retention {
    pub days: u32,
    pub archive: Option<PathBuf>,
}

/// The newest horizon.
#[derive(Clone, Debug)]
pub struct Horizon {
    pub seq: u64,
    pub root: Hash,
    /// Row S's own time (ms).
    pub at: i64,
    pub pruned_at: i64,
}

pub async fn horizon<'c, E>(db: E) -> anyhow::Result<Option<Horizon>>
where
    E: sqlx::Executor<'c, Database = sqlx::Sqlite>,
{
    let Some(r) = sqlx::query("SELECT seq, root, at, pruned_at FROM audit_horizon ORDER BY seq DESC LIMIT 1")
        .fetch_optional(db)
        .await?
    else {
        return Ok(None);
    };
    let root: Vec<u8> = r.get(1);
    Ok(Some(Horizon {
        seq: r.get::<i64, _>(0) as u64,
        root: root.try_into().map_err(|_| anyhow::anyhow!("the audit horizon's root isn't 32 bytes"))?,
        at: r.get(2),
        pruned_at: r.get(3),
    }))
}

/// A time in milliseconds as a date a person reads.
pub fn date(ms: i64) -> String {
    jiff::Timestamp::from_millisecond(ms).map(|t| t.strftime("%-d %b %Y").to_string()).unwrap_or_default()
}

/// What a lookup of a pruned row says: policy, not loss.
pub fn pruned_message(seq: u64, h: &Horizon) -> String {
    format!("audit row {seq} was pruned (before the horizon of {}, row {})", date(h.pruned_at), h.seq)
}

/// The tree at `size` leaves, rebuilt from the stored hashes.
pub async fn frontier_at<'c, E>(audit: &Audit, db: E, size: u64) -> anyhow::Result<Frontier>
where
    E: sqlx::Executor<'c, Database = sqlx::Sqlite>,
{
    let need = tree::needed(|get| Frontier::resume(size, get).map(|_| ()));
    let have = audit.log.fetch_hashes(db, &need).await?;
    Ok(Frontier::resume(size, |i| have.get(&i).copied())?)
}

/// The largest size someone outside the database has committed to: the anchor folder's latest checkpoint or a
/// configured witness's cosignature that checks out. None when there's no anchor folder and no witness.
async fn committed(audit: &Audit, db: &Db) -> anyhow::Result<Option<u64>> {
    let (anchors, witnesses) = (audit.anchors(), audit.log.witnesses());
    if anchors.is_none() && witnesses.is_empty() {
        return Ok(None);
    }
    let mut best = 0u64;
    if let Some(dir) = anchors {
        match std::fs::read_to_string(dir.join(CHECKPOINT_FILE)) {
            Ok(text) => best = Checkpoint::open(&text, &audit.verifier())?.0.size,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    let rows =
        sqlx::query("SELECT size, cosigner, key_id, sig FROM audit_cosignatures WHERE size > ? ORDER BY size DESC")
            .bind(best as i64)
            .fetch_all(db)
            .await?;
    for r in rows {
        let size = r.get::<i64, _>(0) as u64;
        let sig = NoteSignature { name: r.get(1), id: r.get::<i64, _>(2) as u32, sig: r.get(3) };
        let Some(w) = witnesses.iter().find(|w| w.key.name == sig.name && w.key.id == sig.id) else { continue };
        let mut conn = db.acquire().await?;
        let root = audit.log.stored_root(&mut conn, size).await?;
        if w.key.check(&audit.log.checkpoint_of(size, root).text(), &sig).is_none() {
            best = size;
            break;
        }
    }
    Ok(Some(best))
}

/// What one prune did.
#[derive(Debug, PartialEq)]
pub struct Pruned {
    /// The horizon it set, if it set a new one.
    pub horizon: Option<u64>,
    /// Rows deleted, an earlier prune's leftovers included.
    pub removed: u64,
}

/// Prune rows older than `r.days`, up to what's committed outside; then delete every row below the horizon.
pub async fn prune(audit: &Audit, db: &Db, r: &Retention, now: i64) -> anyhow::Result<Pruned> {
    anyhow::ensure!(r.days >= MIN_DAYS, "audit retention: at least {MIN_DAYS} days");
    let current = horizon(db).await?.map_or(0, |h| h.seq);
    let cutoff = now - i64::from(r.days) * 86_400_000;
    let hashed = crate::tlog::leaves_for(audit.log.hash_count(db).await?).unwrap_or(0);
    let limit = committed(audit, db).await?.unwrap_or(u64::MAX).min(hashed);
    let s = newest_before(db, cutoff, limit).await?;
    let mut set = None;
    if let Some(s) = s.map(|s| s as u64).filter(|&s| s > current.max(1)) {
        set_horizon(audit, db, r, s, now).await?;
        set = Some(s);
    }
    let removed = delete_below(db).await?;
    Ok(Pruned { horizon: set, removed })
}

/// The newest signed row, up to `limit`, below the first row that isn't older than `cutoff`: the furthest a prune may
/// set its horizon. Found from the oldest row kept up to the first that isn't older than the cutoff, then the newest
/// signed row below that, so a prune reads only the rows it may remove. `MAX(seq) WHERE at < ?` read every row the log
/// keeps instead, 30 days of them and more: 4.2 s after a restart on a busy disk, and the plane prunes 5 minutes after
/// every start (sc-13272). Rows are written in time order; if a clock ever went back, a row older than the cutoff after
/// a newer one stays until a later prune, never the other way round.
async fn newest_before(db: &Db, cutoff: i64, limit: u64) -> anyhow::Result<Option<i64>> {
    let newer: Option<i64> = sqlx::query_scalar("SELECT seq FROM audit_log WHERE at >= ? ORDER BY seq LIMIT 1")
        .bind(cutoff)
        .fetch_optional(db)
        .await?;
    Ok(sqlx::query_scalar(
        "SELECT seq FROM audit_log WHERE seq < ? AND seq <= ? AND sig IS NOT NULL ORDER BY seq DESC LIMIT 1",
    )
    .bind(newer.unwrap_or(i64::MAX))
    .bind(limit.min(i64::MAX as u64) as i64)
    .fetch_optional(db)
    .await?)
}

/// Archive rows below `s`, record the prune in the log, set the horizon, and copy it to the anchor folder.
async fn set_horizon(audit: &Audit, db: &Db, r: &Retention, s: u64, now: i64) -> anyhow::Result<()> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!("SELECT {ROW_COLUMNS} FROM audit_log WHERE seq = ?")))
        .bind(s as i64)
        .fetch_one(db)
        .await?;
    let entry = row_entry(&row).map_err(|why| anyhow::anyhow!("audit row {s}: {why}"))?;
    let sig: Vec<u8> = row.get("sig");
    let mut conn = db.acquire().await?;
    let root = audit.log.stored_root(&mut conn, s).await?;
    drop(conn);
    // Row S is where verify starts: it must be the row the tree holds, signed over the tree as it is.
    let log = audit.verifier();
    let mut f = frontier_at(audit, db, s - 1).await?;
    f.push(entry.leaf());
    anyhow::ensure!(f.root() == root, "audit row {s} doesn't match the tree's hashes: not pruning");
    anyhow::ensure!(
        audit.log.checkpoint_of(s, root).note(&log, &sig).verified_by(&log),
        "audit row {s}'s signature doesn't match the tree: not pruning"
    );
    let archived = match &r.archive {
        Some(dir) => Some(archive(db, dir, s).await?),
        None => None,
    };
    let removed: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE seq < ?").bind(s as i64).fetch_one(db).await?;
    let e = Entry {
        decision: DECISION.into(),
        subject: "fleetlayer-control".into(),
        verb: "audit".into(),
        target: target(s),
        reason: format!(
            "rows before {s} pruned: {removed} rows older than {} days; the tree at {s} has root {}; {}",
            r.days,
            hex::encode(root),
            match &archived {
                Some(file) => format!("archived in {}", file.display()),
                None => "not archived".into(),
            }
        ),
    };
    audit.write(db, crate::db::DEFAULT_TENANT, &e, 1).await?;
    sqlx::query("INSERT INTO audit_horizon (seq, root, at, pruned_at) VALUES (?, ?, ?, ?)")
        .bind(s as i64)
        .bind(root.as_slice())
        .bind(entry.at)
        .bind(now)
        .execute(db)
        .await?;
    if let Some(dir) = audit.anchors() {
        let note = audit.log.checkpoint(db, s).await?.unwrap_or_default();
        let text = format!(
            "audit horizon {s}\nroot {}\nrow at {}\npruned at {}\n\n{note}",
            hex::encode(root),
            jiff::Timestamp::from_millisecond(entry.at).map(|t| t.to_string()).unwrap_or_default(),
            jiff::Timestamp::from_millisecond(now).map(|t| t.to_string()).unwrap_or_default(),
        );
        let dir = dir.join(HORIZON_DIR);
        std::fs::create_dir_all(&dir)?;
        let file = dir.join(s.to_string());
        if !file.exists() {
            std::fs::write(&file, text)?;
        }
    }
    Ok(())
}

/// One archived row: its position, its leaf's bytes and its signature, base64.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Archived {
    pub seq: u64,
    pub entry: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sig: Option<String>,
}

/// Write every row still below `s` to `dir` as one gzip file of JSON lines, mode 0600, before they're deleted.
async fn archive(db: &Db, dir: &Path, s: u64) -> anyhow::Result<PathBuf> {
    use base64::Engine as _;
    use std::io::Write as _;
    let b64 = base64::engine::general_purpose::STANDARD;
    let first: Option<i64> = sqlx::query_scalar("SELECT MIN(seq) FROM audit_log").fetch_one(db).await?;
    let first = first.unwrap_or(1).max(1) as u64;
    std::fs::create_dir_all(dir)?;
    let file = dir.join(format!("audit-{first:012}-{:012}.jsonl.gz", s - 1));
    let part = file.with_extension("gz.part");
    let out = private_file(&part)?;
    let mut gz = flate2::write::GzEncoder::new(std::io::BufWriter::new(out), flate2::Compression::default());
    let mut after = first as i64 - 1;
    loop {
        let page = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {ROW_COLUMNS} FROM audit_log WHERE seq > ? AND seq < ? ORDER BY seq LIMIT ?"
        )))
        .bind(after)
        .bind(s as i64)
        .bind(crate::tlog::PAGE)
        .fetch_all(db)
        .await?;
        let Some(last) = page.last() else { break };
        after = last.get("seq");
        for r in &page {
            let seq = r.get::<i64, _>("seq") as u64;
            let entry = row_entry(r).map_err(|why| anyhow::anyhow!("audit row {seq}: {why}"))?;
            let a = Archived {
                seq,
                entry: b64.encode(entry.encode()),
                sig: r.get::<Option<Vec<u8>>, _>("sig").map(|s| b64.encode(s)),
            };
            serde_json::to_writer(&mut gz, &a)?;
            gz.write_all(b"\n")?;
        }
    }
    let mut out = gz.finish()?.into_inner().map_err(|e| e.into_error())?;
    out.flush()?;
    out.sync_all()?;
    std::fs::rename(&part, &file)?;
    Ok(file)
}

fn private_file(path: &Path) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(path)
}

/// Delete every row below the horizon, a batch at a time.
async fn delete_below(db: &Db) -> anyhow::Result<u64> {
    let mut removed = 0;
    loop {
        let n = sqlx::query(
            "DELETE FROM audit_log WHERE seq IN (SELECT seq FROM audit_log
               WHERE seq < (SELECT COALESCE(MAX(seq), 0) FROM audit_horizon) ORDER BY seq LIMIT ?)",
        )
        .bind(BATCH)
        .execute(db)
        .await?
        .rows_affected();
        removed += n;
        if n < BATCH as u64 {
            return Ok(removed);
        }
        tokio::time::sleep(PAUSE).await;
    }
}

/// Check archived rows in `dir` up to row `rows` against the tree's stored leaf hashes: (rows checked, the rows past
/// `rows`, left unchecked, problems). `rows` is the log as `audit verify`'s snapshot holds it: a prune running at the
/// same time archives rows before it commits, and those are checked next time (sc-12334).
pub async fn check_archive(
    audit: &Audit,
    conn: &mut sqlx::SqliteConnection,
    dir: &Path,
    rows: u64,
) -> anyhow::Result<(u64, Vec<u64>, Vec<String>)> {
    use base64::Engine as _;
    use std::io::BufRead as _;
    let b64 = base64::engine::general_purpose::STANDARD;
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.to_string_lossy().ends_with(".jsonl.gz"))
        .collect();
    files.sort();
    let (mut checked, mut newer, mut problems) = (0u64, vec![], vec![]);
    for f in files {
        let reader = std::io::BufReader::new(flate2::read::GzDecoder::new(std::fs::File::open(&f)?));
        for line in reader.lines() {
            let line = line?;
            let a: Archived = match serde_json::from_str(&line) {
                Ok(a) => a,
                Err(e) => {
                    problems.push(format!("{}: a line isn't an archived row: {e}", f.display()));
                    continue;
                }
            };
            let Ok(bytes) = b64.decode(&a.entry) else {
                problems.push(format!("{}: row {}'s entry isn't base64", f.display(), a.seq));
                continue;
            };
            if a.seq > rows {
                newer.push(a.seq);
                continue;
            }
            let idx = tree::stored_index(0, a.seq - 1);
            let stored = audit.log.fetch_hashes(&mut *conn, &[idx]).await?;
            if stored.get(&idx) != Some(&tree::leaf_hash(&bytes)) {
                problems.push(format!("{}: row {} doesn't match the tree", f.display(), a.seq));
            }
            checked += 1;
        }
    }
    Ok((checked, newer, problems))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 86_400_000;

    fn e(target: &str) -> Entry {
        Entry {
            decision: "allowed".into(),
            subject: "a@x".into(),
            verb: "message".into(),
            target: target.into(),
            reason: "r".into(),
        }
    }

    /// A log of `n` rows, anchored in `anchors` and kept 30 days, archived in `archive` if given.
    async fn log(n: usize, anchors: &Path, archive: Option<PathBuf>) -> (Audit, Db) {
        let db = crate::db::open_memory().await.unwrap();
        let a = Audit::new(Some(b"a key of at least thirty-two characters".to_vec()))
            .with_anchors(Some(anchors.to_path_buf()))
            .with_retention(Some(Retention { days: 30, archive }));
        for i in 0..n {
            a.record(&db, crate::db::DEFAULT_TENANT, e(&format!("t{i}@x"))).await.unwrap();
        }
        (a, db)
    }

    async fn verified(a: &Audit, db: &Db, anchors: &Path) -> (Vec<String>, bool) {
        verify(a, db, Some(anchors)).await.unwrap()
    }

    /// Rows past the retention that the anchor folder has seen are pruned up to the newest of them, which stays with
    /// every hash; the prune records itself and copies the horizon to the anchor folder; the rows went to the archive
    /// (mode 0600) first; verify passes, checks the archive, and goes on passing as the log grows; a lookup below the
    /// horizon says the row was pruned; and pruning again sets nothing new.
    #[tokio::test]
    async fn old_rows_seen_outside_are_pruned_and_the_log_still_verifies() {
        let anchors = tempfile::tempdir().unwrap();
        let archive = tempfile::tempdir().unwrap();
        let (a, db) = log(10, anchors.path(), Some(archive.path().to_path_buf())).await;
        a.publish(&db, anchors.path()).await.unwrap();
        let later = now_ms() + 40 * DAY;
        let r = a.retention().unwrap().clone();
        let p = prune(&a, &db, &r, later).await.unwrap();
        assert_eq!(p, Pruned { horizon: Some(10), removed: 9 });
        let left: Vec<i64> = sqlx::query_scalar("SELECT seq FROM audit_log ORDER BY seq").fetch_all(&db).await.unwrap();
        assert_eq!(left, [10, 11], "row S and the prune's own row");
        assert!(anchors.path().join(HORIZON_DIR).join("10").exists());
        let files: Vec<_> = std::fs::read_dir(archive.path()).unwrap().flatten().collect();
        assert_eq!(files.len(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(files[0].metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
        let (report, ok) = verified(&a, &db, anchors.path()).await;
        assert!(ok, "{report:#?}");
        assert!(report.iter().any(|l| l.starts_with("Rows 1..9 pruned on")), "{report:#?}");
        assert!(report.iter().any(|l| l.contains("9 pruned rows checked against the tree")), "{report:#?}");
        let e = a.entry(&db, 3).await.unwrap_err();
        assert!(e.to_string().contains("audit row 4 was pruned (before the horizon of"), "{e}");
        assert!(a.entry(&db, 9).await.unwrap().is_some(), "row S stays");

        a.record(&db, crate::db::DEFAULT_TENANT, e_after()).await.unwrap();
        a.publish(&db, anchors.path()).await.unwrap();
        assert!(verified(&a, &db, anchors.path()).await.1);
        assert_eq!(prune(&a, &db, &r, now_ms()).await.unwrap(), Pruned { horizon: None, removed: 0 });
    }

    /// A cutoff in the middle of the log: the rows older than it are pruned up to the newest of them, and the rows from
    /// the first one at the cutoff on stay (sc-13272's query, which reads only the rows it may remove).
    #[tokio::test]
    async fn a_prune_stops_at_the_first_row_inside_the_retention() {
        let anchors = tempfile::tempdir().unwrap();
        let db = crate::db::open_memory().await.unwrap();
        let a = Audit::new(Some(b"a key of at least thirty-two characters".to_vec()))
            .with_anchors(Some(anchors.path().to_path_buf()))
            .with_retention(Some(Retention { days: 30, archive: None }));
        for i in 0..10 {
            a.record(&db, crate::db::DEFAULT_TENANT, e(&format!("t{i}@x"))).await.unwrap();
            // A millisecond of its own for each row, so the cutoff falls between two of them.
            tokio::time::sleep(std::time::Duration::from_millis(3)).await;
        }
        a.publish(&db, anchors.path()).await.unwrap();
        let at6: i64 = sqlx::query_scalar("SELECT at FROM audit_log WHERE seq = 6").fetch_one(&db).await.unwrap();
        let r = a.retention().unwrap().clone();
        let p = prune(&a, &db, &r, at6 + 30 * DAY).await.unwrap();
        assert_eq!(p, Pruned { horizon: Some(5), removed: 4 });
        let left: Vec<i64> = sqlx::query_scalar("SELECT seq FROM audit_log ORDER BY seq").fetch_all(&db).await.unwrap();
        assert_eq!(left, [5, 6, 7, 8, 9, 10, 11], "row S, the rows inside the retention and the prune's own row");
        assert!(verified(&a, &db, anchors.path()).await.1);
    }

    fn e_after() -> Entry {
        e("later@x")
    }

    /// Nothing anyone outside has seen yet: nothing pruned, however old.
    #[tokio::test]
    async fn rows_nobody_outside_has_seen_stay() {
        let anchors = tempfile::tempdir().unwrap();
        let (a, db) = log(5, anchors.path(), None).await;
        let r = a.retention().unwrap().clone();
        assert_eq!(prune(&a, &db, &r, now_ms() + 40 * DAY).await.unwrap(), Pruned { horizon: None, removed: 0 });
        // Newer than the retention: nothing either, once published.
        a.publish(&db, anchors.path()).await.unwrap();
        assert_eq!(prune(&a, &db, &r, now_ms()).await.unwrap(), Pruned { horizon: None, removed: 0 });
        assert!(horizon(&db).await.unwrap().is_none());
    }

    /// A horizon set behind the log's back (no prune row of its own, too recent) fails verify; the triggers refuse
    /// changing any row, deleting one at or above the horizon, and a horizon that doesn't move forward.
    #[tokio::test]
    async fn a_horizon_set_by_hand_fails_verify_and_the_tables_stay_append_only() {
        let anchors = tempfile::tempdir().unwrap();
        let (a, db) = log(6, anchors.path(), None).await;
        a.publish(&db, anchors.path()).await.unwrap();
        let mut conn = db.acquire().await.unwrap();
        let root = a.log.stored_root(&mut conn, 4).await.unwrap();
        drop(conn);
        let at: i64 = sqlx::query_scalar("SELECT at FROM audit_log WHERE seq = 4").fetch_one(&db).await.unwrap();
        let set = |seq: i64| {
            sqlx::query("INSERT INTO audit_horizon (seq, root, at, pruned_at) VALUES (?, ?, ?, ?)")
                .bind(seq)
                .bind(root.as_slice())
                .bind(at)
                .bind(now_ms())
                .execute(&db)
        };
        set(4).await.unwrap();
        sqlx::query("DELETE FROM audit_log WHERE seq < 4").execute(&db).await.unwrap();
        let (report, ok) = verified(&a, &db, anchors.path()).await;
        assert!(!ok);
        assert!(report.iter().any(|l| l.contains("has no row of its own recording the prune")), "{report:#?}");
        assert!(report.iter().any(|l| l.contains("newer than the retention")), "{report:#?}");
        assert!(set(3).await.is_err(), "a horizon only moves forward");
        assert!(sqlx::query("DELETE FROM audit_log WHERE seq = 4").execute(&db).await.is_err(), "row S stays");
        assert!(sqlx::query("UPDATE audit_log SET reason = 'x' WHERE seq = 5").execute(&db).await.is_err());
        assert!(sqlx::query("DELETE FROM audit_horizon").execute(&db).await.is_err());
    }

    /// A horizon naming a row the log doesn't hold, or one past the tree's hashes, is a finding, never silence or an
    /// error.
    #[tokio::test]
    async fn a_horizon_without_its_row_or_past_the_hashes_fails_verify() {
        let anchors = tempfile::tempdir().unwrap();
        let (a, db) = log(6, anchors.path(), None).await;
        a.publish(&db, anchors.path()).await.unwrap();
        let mut conn = db.acquire().await.unwrap();
        let root = a.log.stored_root(&mut conn, 4).await.unwrap();
        drop(conn);
        let set = |seq: i64| {
            sqlx::query("INSERT INTO audit_horizon (seq, root, at, pruned_at) VALUES (?, ?, 1, ?)")
                .bind(seq)
                .bind(root.as_slice())
                .bind(now_ms())
                .execute(&db)
        };
        // Row 4 deleted by hand below a later horizon's reach: first a horizon at 5, then row 4's place is empty.
        set(5).await.unwrap();
        sqlx::query("DELETE FROM audit_log WHERE seq < 5").execute(&db).await.unwrap();
        sqlx::query("DROP TRIGGER audit_log_no_delete").execute(&db).await.unwrap();
        sqlx::query("DELETE FROM audit_log WHERE seq = 5").execute(&db).await.unwrap();
        let (report, ok) = verified(&a, &db, anchors.path()).await;
        assert!(!ok);
        assert!(report.iter().any(|l| l.contains("the horizon names row 5, which isn't in the log")), "{report:#?}");
        // Past the end of the tree: reported, not an error.
        set(100).await.unwrap();
        let (report, ok) = verified(&a, &db, anchors.path()).await;
        assert!(!ok);
        assert!(report.iter().any(|l| l == "the horizon at row 100 is past the tree's hashes"), "{report:#?}");
    }

    /// verify reads one snapshot (sc-12334): a log that grows, publishes and prunes while it's checked passes every
    /// time. Before, rows appended between the walk and the closing counts read as "hashes past the last row" or "rows
    /// outside the log's positions", and a publish that widened the latest checkpoint's partial tile as a missing tile.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn verify_passes_while_the_log_grows_publishes_and_prunes() {
        let anchors = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let archive = tempfile::tempdir().unwrap();
        let db = crate::db::open(&dir.path().join("control.db")).await.unwrap();
        let a = std::sync::Arc::new(
            Audit::new(Some(b"a key of at least thirty-two characters".to_vec()))
                .with_anchors(Some(anchors.path().to_path_buf()))
                .with_retention(Some(Retention { days: 30, archive: Some(archive.path().to_path_buf()) })),
        );
        for i in 0..40 {
            a.record(&db, crate::db::DEFAULT_TENANT, e(&format!("t{i}@x"))).await.unwrap();
        }
        a.publish(&db, anchors.path()).await.unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let writer = {
            let (a, db, stop, anchors) = (a.clone(), db.clone(), stop.clone(), anchors.path().to_path_buf());
            tokio::spawn(async move {
                let r = a.retention().unwrap().clone();
                let mut i = 0u64;
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    a.record(&db, crate::db::DEFAULT_TENANT, e(&format!("w{i}@x"))).await.unwrap();
                    if i.is_multiple_of(3) {
                        a.publish(&db, &anchors).await.unwrap();
                    }
                    if i % 25 == 24 {
                        prune(&a, &db, &r, now_ms() + 40 * DAY).await.unwrap();
                    }
                    i += 1;
                }
                i
            })
        };
        for _ in 0..40 {
            let (report, ok) = verify(&a, &db, Some(anchors.path())).await.unwrap();
            assert!(ok, "{report:#?}");
            // GET /v1/audit/verify counts problems from these lines: a passing check has none.
            assert!(!report.iter().any(|l| crate::audit::is_problem(l)), "{report:#?}");
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let written = writer.await.unwrap();
        assert!(written > 25, "the log grew and was pruned while it was checked ({written} rows)");
        assert!(horizon(&db).await.unwrap().is_some());
    }

    /// A missing partial tile of the latest checkpoint counts as replaced only by a wider copy holding its hashes: an
    /// empty or made-up wider file left in its place is still a missing tile (hosted audit on sc-12334).
    #[tokio::test]
    async fn only_a_wider_tile_with_the_same_hashes_stands_in_for_a_missing_one() {
        let anchors = tempfile::tempdir().unwrap();
        let (a, db) = log(5, anchors.path(), None).await;
        a.publish(&db, anchors.path()).await.unwrap();
        let tile = fleetlayer_tlog::tiles::Tile { level: 0, index: 0, width: 5 };
        let path = anchors.path().join(tile.path());
        let want = a.log.tile_data(&db, &tile).await.unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), want, "the latest checkpoint's partial tile");
        std::fs::remove_file(&path).unwrap();
        let wider = anchors.path().join(fleetlayer_tlog::tiles::Tile { width: 6, ..tile }.path());
        let missing =
            |report: &[String]| report.iter().any(|l| l.ends_with(&format!("{}: is missing", path.display())));
        std::fs::write(&wider, b"").unwrap();
        let (report, ok) = verified(&a, &db, anchors.path()).await;
        assert!(!ok && missing(&report), "an empty wider file: {report:#?}");
        std::fs::write(&wider, [0u8; 6 * 32]).unwrap();
        let (report, ok) = verified(&a, &db, anchors.path()).await;
        assert!(!ok && missing(&report), "a wider file with other hashes: {report:#?}");
        std::fs::write(&wider, [want.as_slice(), &[7u8; 32]].concat()).unwrap();
        let (report, ok) = verified(&a, &db, anchors.path()).await;
        assert!(ok, "a wider copy that holds the tile's hashes: {report:#?}");
    }

    /// An archived row past the log's live end is a finding, not a row left for the next check (hosted audit on
    /// sc-12334): a prune only archives rows weeks older than the end, so it's planted, or the log was cut back.
    #[tokio::test]
    async fn an_archived_row_past_the_end_of_the_log_fails_verify() {
        use std::io::Write as _;
        let anchors = tempfile::tempdir().unwrap();
        let archive = tempfile::tempdir().unwrap();
        let (a, db) = log(10, anchors.path(), Some(archive.path().to_path_buf())).await;
        a.publish(&db, anchors.path()).await.unwrap();
        let r = a.retention().unwrap().clone();
        prune(&a, &db, &r, now_ms() + 40 * DAY).await.unwrap();
        assert!(verified(&a, &db, anchors.path()).await.1);
        let f = std::fs::File::create(archive.path().join("audit-planted.jsonl.gz")).unwrap();
        let mut gz = flate2::write::GzEncoder::new(f, flate2::Compression::default());
        let line = Archived {
            seq: 1000,
            entry: base64::Engine::encode(&base64::engine::general_purpose::STANDARD, b"x"),
            sig: None,
        };
        writeln!(gz, "{}", serde_json::to_string(&line).unwrap()).unwrap();
        gz.finish().unwrap();
        let (report, ok) = verified(&a, &db, anchors.path()).await;
        assert!(!ok, "{report:#?}");
        assert!(
            report.iter().any(|l| l == "1 archived rows are past the log's end (row 11), the first row 1000"),
            "{report:#?}"
        );
        assert!(!report.iter().any(|l| l.ends_with("left for the next one")), "{report:#?}");
    }
}
