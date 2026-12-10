//! Giving the database's free pages back to the disk (sc-12254).
//!
//! Pruning (check events, tool connections, the audit log past its retention) frees pages, and SQLite reuses them,
//! but a database without `auto_vacuum` never gets smaller: its file stays at its high-water mark. A new database is
//! created with `auto_vacuum = INCREMENTAL` ([`crate::db::open`]), and the checkpoint task ([`crate::checkpoint`])
//! gives free pages back a few MiB at a time with [`step`], so the write lock is never held for long.
//!
//! A database made before that has `auto_vacuum = NONE`, which only a full `VACUUM` changes. That rewrites the whole
//! file and holds the write lock while it does, so the server does it at start, before it listens, only for a small
//! file ([`AT_START_UP_TO`]); a bigger one keeps working as before, `/healthz` says `autoVacuum: "none"` and warns, and
//! `fleetlayer-control vacuum`, run once while the server is stopped, converts it ([`convert`]).

use std::time::{Duration, Instant};

use crate::db::Db;

/// A database this size or smaller is converted at start: rewriting it takes a few seconds at most.
pub const AT_START_UP_TO: i64 = 256 * 1024 * 1024;
/// Free pages given back in one step (4 KiB each: 8 MiB), so one step holds the write lock for milliseconds.
const STEP: i64 = 2048;
/// Free pages kept for the next writes to reuse rather than grow the file again (4 MiB).
const KEEP: i64 = 1024;
/// A step that takes longer than this is logged with its time.
const SLOW: Duration = Duration::from_secs(1);

/// SQLite's `auto_vacuum` setting as `/healthz` names it.
pub fn mode_name(mode: i64) -> &'static str {
    match mode {
        0 => "none",
        1 => "full",
        2 => "incremental",
        _ => "unknown",
    }
}

/// The database's `auto_vacuum` mode (0 none, 1 full, 2 incremental) and size in bytes.
async fn mode_and_bytes(db: &Db) -> anyhow::Result<(i64, i64)> {
    let mode: i64 = sqlx::query_scalar("PRAGMA auto_vacuum").fetch_one(db).await?;
    let pages: i64 = sqlx::query_scalar("PRAGMA page_count").fetch_one(db).await?;
    let page: i64 = sqlx::query_scalar("PRAGMA page_size").fetch_one(db).await?;
    Ok((mode, pages * page))
}

/// Turn on incremental `auto_vacuum` with one full `VACUUM`, if it isn't on: answers how long that took (none when
/// it was on already). Takes the write lock for the whole rewrite, and needs free space for a second copy of the
/// file, both in its directory (the WAL) and in the temporary directory (`SQLITE_TMPDIR`, else `/var/tmp` or `/tmp`).
/// Connections opened before it keep reporting the old mode, and their steps do nothing: run it before the checkpoint
/// task connects (at start), or with the server stopped.
pub async fn convert(db: &Db) -> anyhow::Result<Option<Duration>> {
    let (mode, bytes) = mode_and_bytes(db).await?;
    if mode == 2 {
        return Ok(None);
    }
    let start = Instant::now();
    tracing::info!(bytes, "turning on incremental auto_vacuum: rewriting the database once (VACUUM)");
    // The setting is the connection's until the VACUUM writes it into the file: both on one connection.
    let mut conn = db.acquire().await?;
    sqlx::query("PRAGMA auto_vacuum = INCREMENTAL").execute(&mut *conn).await?;
    sqlx::query("VACUUM").execute(&mut *conn).await?;
    // The rewrite went through the WAL: copy it in and cut the WAL back now rather than at the next checkpoint.
    sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)").execute(&mut *conn).await?;
    drop(conn);
    let took = start.elapsed();
    let (_, after) = mode_and_bytes(db).await?;
    tracing::info!(took_ms = took.as_millis() as u64, bytes_before = bytes, bytes_after = after, "database vacuumed");
    Ok(Some(took))
}

/// `fleetlayer-control vacuum`: [`convert`], saying how long it took.
pub async fn command(db: &Db) -> anyhow::Result<()> {
    match convert(db).await? {
        Some(took) => println!("Vacuumed in {:.1} s: free pages are given back from now on.", took.as_secs_f64()),
        None => println!("Nothing to do: this database gives free pages back already."),
    }
    Ok(())
}

/// At the server's start, before it listens: [`convert`] a database up to [`AT_START_UP_TO`]; a bigger one is left
/// as it is, with a warning saying how to convert it.
pub async fn at_start(db: &Db) -> anyhow::Result<()> {
    let (mode, bytes) = mode_and_bytes(db).await?;
    if mode == 2 {
        return Ok(());
    }
    if bytes > AT_START_UP_TO {
        tracing::warn!(
            bytes,
            "the database doesn't give free pages back (auto_vacuum is {}), and it's too big to rewrite at start: stop \
             the server and run `fleetlayer-control vacuum` once",
            mode_name(mode)
        );
        return Ok(());
    }
    convert(db).await?;
    Ok(())
}

/// `/healthz`'s warning for a database that doesn't give free pages back (none while its mode is unknown, -1).
pub fn warning(mode: i64, free_bytes: i64) -> Option<String> {
    matches!(mode, 0 | 1).then(|| {
        format!(
            "the database doesn't give free pages back to the disk ({} MiB free inside it now): stop the server and run \
             `fleetlayer-control vacuum` once",
            free_bytes / (1024 * 1024)
        )
    })
}

/// One step of giving free pages back, on the checkpoint task's connection: at most [`STEP`] pages, keeping
/// [`KEEP`]. Answers the `auto_vacuum` mode and the free pages left. The file shrinks once the next checkpoint has
/// copied the step's pages in.
pub async fn step(conn: &mut sqlx::SqliteConnection) -> anyhow::Result<(i64, i64)> {
    let mode: i64 = sqlx::query_scalar("PRAGMA auto_vacuum").fetch_one(&mut *conn).await?;
    let free: i64 = sqlx::query_scalar("PRAGMA freelist_count").fetch_one(&mut *conn).await?;
    if mode != 2 || free <= KEEP {
        return Ok((mode, free));
    }
    let pages = (free - KEEP).min(STEP);
    let start = Instant::now();
    // `pages` is a number computed here, never text from outside.
    sqlx::query(sqlx::AssertSqlSafe(format!("PRAGMA incremental_vacuum({pages})"))).execute(&mut *conn).await?;
    let took = start.elapsed();
    if took >= SLOW {
        tracing::info!(took_ms = took.as_millis() as u64, pages, "incremental vacuum: slow, the disk is busy");
    }
    let free: i64 = sqlx::query_scalar("PRAGMA freelist_count").fetch_one(&mut *conn).await?;
    Ok((mode, free))
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn fill_and_prune(db: &Db) {
        sqlx::query("CREATE TABLE t (x BLOB)").execute(db).await.unwrap();
        // About 5,000 pages, then most of them freed, as a prune frees them.
        for _ in 0..5000 {
            sqlx::query("INSERT INTO t VALUES (zeroblob(4000))").execute(db).await.unwrap();
        }
        sqlx::query("DELETE FROM t WHERE rowid > 100").execute(db).await.unwrap();
    }

    fn file_size(path: &std::path::Path) -> u64 {
        std::fs::metadata(path).unwrap().len()
    }

    /// A new database gives pruned pages back in steps, and its file gets smaller once they're checkpointed.
    #[tokio::test]
    async fn the_file_gets_smaller_after_a_prune() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("control.db");
        let db = crate::db::open(&path).await.unwrap();
        let mut conn = crate::checkpoint::connect(&db).await.unwrap();
        fill_and_prune(&db).await;
        crate::checkpoint::once(&mut conn).await.unwrap();
        let before = file_size(&path);
        let (mode, free) = step(&mut conn).await.unwrap();
        assert_eq!(mode, 2, "new databases are incremental");
        assert!(free > KEEP, "one step gives back at most {STEP} pages: {free} left");
        let (_, free) = step(&mut conn).await.unwrap();
        assert_eq!(free, KEEP, "and the next ones the rest, keeping {KEEP}");
        crate::checkpoint::once(&mut conn).await.unwrap();
        let after = file_size(&path);
        assert!(after + 1500 * 4096 < before, "the file shrank: {before} -> {after}");
        let (_, free) = step(&mut conn).await.unwrap();
        assert_eq!(free, KEEP, "nothing more to give back");
    }

    /// A database made before incremental auto_vacuum: converted by one VACUUM, after which steps work.
    #[tokio::test]
    async fn an_old_database_is_converted_once() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("control.db");
        {
            use sqlx::ConnectOptions;
            let opts = sqlx::sqlite::SqliteConnectOptions::new().filename(&path).create_if_missing(true);
            let mut c = opts.connect().await.unwrap();
            sqlx::query("CREATE TABLE old (x)").execute(&mut c).await.unwrap();
        }
        let db = crate::db::open(&path).await.unwrap();
        let (mode, _) = mode_and_bytes(&db).await.unwrap();
        assert_eq!(mode, 0, "an existing database keeps its mode until a VACUUM");
        assert!(warning(mode, 0).unwrap().contains("fleetlayer-control vacuum"));
        fill_and_prune(&db).await;
        let mut conn = crate::checkpoint::connect(&db).await.unwrap();
        let (_, free) = step(&mut conn).await.unwrap();
        assert!(free > 2000, "steps do nothing without auto_vacuum: {free}");
        drop(conn);
        at_start(&db).await.unwrap();
        // A connection opened before the VACUUM still reports the old mode: the checkpoint task opens its own after.
        let mut conn = crate::checkpoint::connect(&db).await.unwrap();
        let mode: i64 = sqlx::query_scalar("PRAGMA auto_vacuum").fetch_one(&mut conn).await.unwrap();
        let pages: i64 = sqlx::query_scalar("PRAGMA page_count").fetch_one(&mut conn).await.unwrap();
        assert_eq!(mode, 2, "small enough to convert at start");
        assert!(pages < 1000, "and the VACUUM gave the free pages back: {pages}");
        assert!(warning(mode, 0).is_none());
        assert!(warning(-1, 0).is_none(), "not read yet: nothing to say");
        drop(conn);
        db.close().await;
        let db = crate::db::open(&path).await.unwrap();
        assert_eq!(convert(&db).await.unwrap(), None, "once only");
    }
}
