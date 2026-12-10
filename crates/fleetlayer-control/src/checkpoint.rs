//! The database's WAL checkpoints, off the requests' path (sc-11912).
//!
//! SQLite's own automatic checkpoint runs inside whichever commit fills the WAL past 1,000 pages: that commit copies
//! the WAL into the database and syncs both files before it returns. With `synchronous = NORMAL` those are the only
//! fsyncs left, so they all land on one unlucky request: a one-row insert into `events` or `reading_history` took 1.8
//! to 3 s on a busy disk while the same statement usually takes well under a millisecond. On a copy of production's
//! database, the inserts that ran a checkpoint were the slowest 0.1% by a factor of hundreds.
//!
//! [`crate::db::open`] turns the automatic checkpoint off, and [`run`] checkpoints every few seconds on a
//! connection of its own, outside the pool so it never holds a request's place. A PASSIVE checkpoint never takes
//! the write lock and never waits for one, so writers go on appending to the WAL while it copies and syncs.
//! `/healthz` reports degraded when no checkpoint has finished for [`STALE`] or the WAL has grown past [`WAL_WARN`]
//! pages (a reader holding an old snapshot keeps a checkpoint from finishing), and a slow checkpoint is logged with its
//! time, so a busy disk shows up in the logs as itself rather than as slow inserts.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use sqlx::Connection;

use crate::db::Db;

/// How often the WAL is checkpointed.
pub const EVERY: Duration = Duration::from_secs(5);
/// A checkpoint that takes longer than this is logged with its time.
const SLOW: Duration = Duration::from_secs(1);
/// No finished checkpoint for this long is degraded.
const STALE: Duration = Duration::from_secs(300);
/// A WAL this many pages long (4 KiB each: about 200 MiB) is degraded: checkpoints aren't keeping up.
const WAL_WARN: i64 = 50_000;

#[derive(Default)]
struct State {
    started: Option<Instant>,
    /// When the last checkpoint finished.
    done: Option<Instant>,
    /// The WAL's length in pages after the last checkpoint, and how many of them it couldn't copy yet.
    wal: i64,
    behind: i64,
    /// The database's size in bytes (its pages, free ones included, not the WAL), read after each checkpoint.
    bytes: i64,
    /// The database's page size, which the WAL's pages share.
    page: i64,
    error: Option<String>,
    /// Its `auto_vacuum` mode and free pages, after the last vacuum step (sc-12254), and since when steps have been
    /// failing, with the last one's error.
    mode: i64,
    free: i64,
    vacuum_failing: Option<(Instant, String)>,
}

static STATE: Mutex<State> = Mutex::new(State {
    started: None,
    done: None,
    wal: 0,
    behind: 0,
    bytes: 0,
    page: 0,
    error: None,
    // Unknown until the first vacuum step reads it: nothing to warn about yet.
    mode: -1,
    free: 0,
    vacuum_failing: None,
});

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// The checkpoints' own connection, outside the pool: [`stop`] closes it before the pool closes, so the pool's
/// last connection is the database's last, and SQLite folds the WAL into the database file as it closes.
static CONN: tokio::sync::Mutex<Option<sqlx::SqliteConnection>> = tokio::sync::Mutex::const_new(None);
static STOPPED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Checkpoint the WAL every [`EVERY`], on a connection of its own with `db`'s settings, until [`stop`].
pub async fn run(db: Db) {
    state().started = Some(Instant::now());
    loop {
        {
            let mut conn = CONN.lock().await;
            if STOPPED.load(std::sync::atomic::Ordering::SeqCst) || db.is_closed() {
                return;
            }
            if conn.is_none() {
                match connect(&db).await {
                    Ok(c) => *conn = Some(c),
                    Err(e) => state().error = Some(format!("no connection for checkpoints: {e}")),
                }
            }
            // Free pages given back first, so the checkpoint right after copies the step in and the file shrinks.
            if let Some(c) = conn.as_mut() {
                vacuum_step(c).await;
            }
            if let Some(c) = conn.as_mut()
                && let Err(e) = once(c).await
            {
                tracing::warn!("checkpointing the database: {e}");
                state().error = Some(e.to_string());
                // Replaced on the next turn, in case the connection itself is what broke.
                if let Some(c) = conn.take() {
                    let _ = c.close().await;
                }
            }
        }
        tokio::time::sleep(EVERY).await;
    }
}

/// A connection of its own, with the pool's settings, whose statements sqlx never logs as slow: a slow checkpoint is
/// logged once, by [`once`], with what it copied, not again as a slow `PRAGMA`.
pub(crate) async fn connect(db: &Db) -> sqlx::Result<sqlx::SqliteConnection> {
    use sqlx::ConnectOptions;
    let opts = (*db.connect_options()).clone().disable_statement_logging();
    opts.connect().await
}

/// One [`crate::vacuum::step`], its result kept for `/healthz`.
async fn vacuum_step(conn: &mut sqlx::SqliteConnection) {
    let r = crate::vacuum::step(conn).await;
    let mut s = state();
    match r {
        Ok((mode, free)) => {
            (s.mode, s.free) = (mode, free);
            s.vacuum_failing = None;
        }
        Err(e) => {
            tracing::warn!("giving the database's free pages back: {e}");
            let since = s.vacuum_failing.as_ref().map_or_else(Instant::now, |(at, _)| *at);
            s.vacuum_failing = Some((since, e.to_string()));
        }
    }
}

/// Close the checkpoints' connection for good: at shutdown, before the pool closes.
pub async fn stop() {
    let mut conn = CONN.lock().await;
    STOPPED.store(true, std::sync::atomic::Ordering::SeqCst);
    if let Some(c) = conn.take() {
        let _ = c.close().await;
    }
}

/// One PASSIVE checkpoint: copies what it can without waiting for anyone. Answers the WAL's length in pages and how
/// many of them it couldn't copy yet.
pub async fn once(conn: &mut sqlx::SqliteConnection) -> anyhow::Result<(i64, i64)> {
    let start = Instant::now();
    // (busy, pages in the WAL, pages copied into the database). Busy is always 0 for PASSIVE; -1s mean not in WAL mode.
    let (_, wal, copied): (i64, i64, i64) =
        sqlx::query_as("PRAGMA wal_checkpoint(PASSIVE)").fetch_one(&mut *conn).await?;
    let took = start.elapsed();
    // Two counters SQLite keeps in the file's header: no table is read.
    let pages: i64 = sqlx::query_scalar("PRAGMA page_count").fetch_one(&mut *conn).await?;
    let page: i64 = sqlx::query_scalar("PRAGMA page_size").fetch_one(&mut *conn).await?;
    if took >= SLOW {
        tracing::info!(
            took_ms = took.as_millis() as u64,
            wal_pages = wal,
            copied,
            "checkpoint: slow, the disk is busy"
        );
    }
    let mut s = state();
    s.done = Some(Instant::now());
    s.wal = wal.max(0);
    s.behind = (wal - copied).max(0);
    s.bytes = pages * page;
    s.page = page;
    s.error = None;
    Ok((s.wal, s.behind))
}

/// `/healthz`'s `database`: `{bytes, walBytes, freeBytes, autoVacuum}` as the last checkpoint left them (null before
/// the first), so an uptime check can alert on growth (sc-12069). `freeBytes` is space inside the file that pruning
/// freed and that's not given back yet (sc-12254).
pub fn database() -> serde_json::Value {
    let s = state();
    if s.done.is_none() {
        return serde_json::Value::Null;
    }
    serde_json::json!({"bytes": s.bytes, "walBytes": s.wal * s.page, "freeBytes": s.free * s.page,
        "autoVacuum": crate::vacuum::mode_name(s.mode)})
}

/// `/healthz`'s warning for a database that doesn't give free pages back (made before sc-12254, too big to convert
/// at start).
pub fn warnings() -> Vec<String> {
    let s = state();
    if s.done.is_none() {
        return vec![];
    }
    crate::vacuum::warning(s.mode, s.free * s.page).into_iter().collect()
}

/// `/healthz`'s view: degraded when checkpoints stopped finishing or the WAL keeps growing.
pub fn problems() -> Vec<String> {
    judge(&state())
}

fn judge(s: &State) -> Vec<String> {
    let Some(started) = s.started else { return vec![] };
    let since = s.done.unwrap_or(started);
    let mut out = vec![];
    if since.elapsed() >= STALE {
        out.push(format!(
            "no database checkpoint has finished for {} seconds{}: the WAL grows and reads slow down",
            since.elapsed().as_secs(),
            s.error.as_deref().map(|e| format!(" ({e})")).unwrap_or_default()
        ));
    }
    if let Some((since, e)) = &s.vacuum_failing
        && since.elapsed() >= STALE
    {
        out.push(format!(
            "giving the database's free pages back has failed for {} seconds ({e}): the file doesn't shrink",
            since.elapsed().as_secs()
        ));
    }
    if s.wal >= WAL_WARN {
        out.push(format!(
            "the database's WAL is {} pages long and {} of them can't be checkpointed yet: something holds an old \
             read open (a long query or a backup that copies the file)",
            s.wal, s.behind
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn writes_wait_for_no_checkpoint_and_the_task_keeps_the_wal_short() {
        let tmp = tempfile::tempdir().unwrap();
        let db = crate::db::open(&tmp.path().join("control.db")).await.unwrap();
        // The writes go through one connection held open throughout, with the pool's settings: when a database's
        // last connection closes, SQLite checkpoints and starts the WAL over, so writes through the pool, whose
        // connections can come and go, made this flaky (450 pages on a busy CI runner).
        let mut w = connect(&db).await.unwrap();
        let auto: i64 = sqlx::query_scalar("PRAGMA wal_autocheckpoint").fetch_one(&mut w).await.unwrap();
        assert_eq!(auto, 0, "commits never run a checkpoint themselves");
        let pooled: i64 = sqlx::query_scalar("PRAGMA wal_autocheckpoint").fetch_one(&db).await.unwrap();
        assert_eq!(pooled, 0, "nor the pool's");
        sqlx::query("CREATE TABLE t (x BLOB)").execute(&mut w).await.unwrap();
        // About 1,500 pages: past the 1,000 at which SQLite would have checkpointed inside a commit.
        for _ in 0..1500 {
            sqlx::query("INSERT INTO t VALUES (zeroblob(4000))").execute(&mut w).await.unwrap();
        }
        let mut conn = connect(&db).await.unwrap();
        let (wal, behind) = once(&mut conn).await.unwrap();
        assert!(wal > 1000, "the WAL held every page until the checkpoint: {wal}");
        assert_eq!(behind, 0, "and the checkpoint copied them all");
        // The next write starts the WAL over from its beginning.
        sqlx::query("INSERT INTO t VALUES (1)").execute(&mut w).await.unwrap();
        let (_, wal, _): (i64, i64, i64) =
            sqlx::query_as("PRAGMA wal_checkpoint(PASSIVE)").fetch_one(&mut conn).await.unwrap();
        assert!(wal < 10, "{wal}");
    }

    #[test]
    fn stale_and_long_wals_are_degraded() {
        let old = Instant::now() - STALE - Duration::from_secs(1);
        let s = State {
            started: Some(old),
            done: None,
            wal: WAL_WARN,
            behind: 7,
            bytes: 0,
            page: 0,
            error: Some("disk I/O error".into()),
            vacuum_failing: Some((old, "database is locked".into())),
            ..State::default()
        };
        let p = judge(&s);
        assert!(p[0].contains("no database checkpoint") && p[0].contains("disk I/O error"), "{p:?}");
        assert!(p[1].contains("free pages back") && p[1].contains("database is locked"), "{p:?}");
        assert!(p[2].contains("7 of them"), "{p:?}");
        let failing_now = State { vacuum_failing: Some((Instant::now(), "busy".into())), ..State::default() };
        assert!(
            judge(&State { started: Some(Instant::now()), ..failing_now }).is_empty(),
            "a failure is retried first"
        );
        assert!(judge(&State { started: Some(old), done: Some(Instant::now()), ..State::default() }).is_empty());
        assert!(judge(&State::default()).is_empty(), "not running (a command, a test): nothing to say");
    }
}
