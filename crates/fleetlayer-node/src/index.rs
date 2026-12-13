//! The transcript index (sc-8150): a full-text index of this node's own transcripts, kept on this node, so a search
//! answers at once, ranked, instead of scanning every file.
//!
//! - One SQLite FTS5 database in the node's state folder (`transcript-index.db`): it moves with the node, and nothing
//!   in it leaves the machine except the excerpts a search answers with.
//! - Indexed: what the person and the agent said (and a peer's messages), and the names of the tools the agent
//!   called. A tool's output only when `transcript_index.tool_output` is on (it's where secrets and noise live).
//! - Every text is scrubbed of the secrets delivered to this node before it's stored, and every excerpt again when
//!   it's served. When the node's secrets change, every stored row is scrubbed again with them, a batch a round, so
//!   a secret delivered after its text was indexed doesn't stay in the database either.
//! - The indexer follows the files the harness plugins list, carrying on in each from where it stopped (a file that
//!   was replaced or cut shorter starts again), and forgets the files that are gone.
//! - Its health: a failure, falling behind the transcripts for long, and growing past `max_size_mb` are problems on
//!   the node's health, so a stuck indexer is noticed and not only a dead one.
//!
//! Queries are words and "quoted phrases" only (never FTS5's own syntax), ranked by FTS5's bm25 with a nudge to the
//! recent, and never logged.

use std::io::{BufRead, Seek};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use fleetlayer_protocol::ext;
use fleetlayer_protocol::link as l;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};

/// `transcript_index:` in node.yaml.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct IndexConfig {
    /// Keep the index (default true). Off, searches scan the transcripts as before.
    pub enabled: bool,
    /// Index what tools answered too (default false): commands' output, files read. It's where secrets and noise
    /// live; scrubbed like the rest when on.
    pub tool_output: bool,
    /// The index's size, in MB, past which the node's health says so (default 2048).
    pub max_size_mb: u64,
}

impl Default for IndexConfig {
    fn default() -> Self {
        IndexConfig { enabled: true, tool_output: false, max_size_mb: 2048 }
    }
}

/// How often the indexer looks for new lines.
pub const EVERY: Duration = Duration::from_secs(30);
/// The pause between rounds while it's behind (building, catching up or scrubbing again): short, so a first index of a
/// big history takes minutes rather than hours, but a pause, so searches and the rest of the node get the lock.
pub const BEHIND_PAUSE: Duration = Duration::from_secs(1);
/// The same on battery, or while the machine is busy with something else: slower, so a laptop's build or its battery
/// doesn't feel it.
pub const GENTLE_PAUSE: Duration = Duration::from_secs(5);
/// The one-minute load past which the machine counts as busy: the indexer's own round is about one.
const BUSY_LOAD: f64 = 2.0;
/// The most it reads in one round, so a first index of a big history doesn't hold the machine.
const ROUND_BYTES: u64 = 256 << 20;
/// How long a search's read waits on a lock (a checkpoint) before the search scans instead.
const READ_WAIT: Duration = Duration::from_secs(2);
/// How long a round's write waits for searches reading.
const WRITE_WAIT: Duration = Duration::from_secs(10);
/// A line longer than this (a huge tool result) is skipped.
const LINE_MAX: usize = 8 << 20;
/// No progress for this long while behind, or behind this long after it had caught up, is a problem.
const BEHIND_TOO_LONG: Duration = Duration::from_secs(15 * 60);
/// The most rows one query reads before ranking them.
const QUERY_ROWS: usize = 4000;
/// The most stored rows scrubbed again in one round after the secrets changed.
const RESCRUB_ROWS: usize = 50_000;
/// How long the copy of a corrupt index is kept, for a look at what went wrong. Not for ever: it holds what the
/// agents said, and stored rows scrubbed again for a secret delivered later aren't scrubbed in it.
const CORRUPT_KEPT: Duration = Duration::from_secs(7 * 86_400);
/// Corrupt again this soon after a repair is a problem on the node's health: something keeps breaking it (the disk, a
/// second writer), and rebuilding won't fix that.
const CORRUPT_AGAIN: Duration = Duration::from_secs(86_400);

/// The last time the index was found corrupt and rebuilt (sc-10494).
#[derive(Debug, Clone)]
struct Repair {
    at: Instant,
    when: jiff::Timestamp,
    why: String,
    /// Whether it was corrupt again within [`CORRUPT_AGAIN`] of the repair before.
    again: bool,
}

#[derive(Debug, Default)]
struct State {
    /// The last round's end, and whether it read everything there was.
    last_round: Option<Instant>,
    caught_up: bool,
    /// Whether it has caught up since the node started: until then it's building (or re-scrubbing), and only a stall
    /// is a problem.
    ever_caught_up: bool,
    /// Since when, after having caught up, there have been transcript lines left that a round didn't get to.
    behind_since: Option<Instant>,
    /// The latest round that read something or scrubbed rows again while behind (or when it fell behind).
    last_progress: Option<Instant>,
    error: Option<String>,
    size: u64,
    rows: u64,
    /// Transcripts with lines left to read after the last round, and rows added per minute in it.
    files_left: u64,
    rows_per_minute: u64,
    rescrubbing: bool,
    /// A search found the database corrupt: the next round rebuilds it.
    corrupt: Option<String>,
    repaired: Option<Repair>,
    /// Whether the database is open, kept here so the status reading doesn't wait for a round to let go of it.
    open: bool,
    /// A wipe of rewritten rows that a search's read kept from finishing: the next round does it again.
    wipe_pending: bool,
}

pub struct TranscriptIndex {
    config: IndexConfig,
    path: PathBuf,
    /// None when it's off or couldn't be opened. Replaced when a corrupt database is rebuilt.
    conn: Mutex<Option<Connection>>,
    state: Mutex<State>,
    /// The most one round reads ([`ROUND_BYTES`]; smaller in tests).
    round_bytes: u64,
}

/// One hit, before its session's tab is known.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub session_id: String,
    pub agent_id: Option<String>,
    pub offset: u64,
    pub kind: String,
    pub at: Option<String>,
    pub excerpt: String,
    pub score: f64,
}

impl TranscriptIndex {
    /// The index in `state_dir` (`transcript-index.db`), opened (and created) now. One that can't be opened is a
    /// problem on the node's health, and searches scan instead.
    pub fn open(state_dir: &Path, config: IndexConfig) -> TranscriptIndex {
        let path = state_dir.join("transcript-index.db");
        let ix = TranscriptIndex {
            config,
            path,
            conn: Mutex::new(None),
            state: Mutex::new(State::default()),
            round_bytes: ROUND_BYTES,
        };
        if ix.config.enabled {
            // A database too damaged to open is moved aside and built again, like one found corrupt later.
            match ix.connect() {
                Ok(c) => {
                    *ix.conn.lock().expect("index connection") = Some(c);
                    ix.set_open(true);
                }
                Err(e) => ix.state.lock().expect("index state").error = Some(e),
            }
        }
        ix
    }

    /// Move a corrupt database aside and open a new, empty one, which the next rounds build again from the
    /// transcripts (sc-10494). The old one is kept as `transcript-index.corrupt.db` (with its write-ahead log, so it
    /// reads as it was) for [`CORRUPT_KEPT`], replacing any copy kept before. Said once in the log and in the status
    /// reading; a problem on the node's health only when it happens again within [`CORRUPT_AGAIN`]. The caller holds
    /// no connection to it.
    fn repair(&self, why: &str) -> Result<Connection, String> {
        tracing::warn!(
            "the transcript index is corrupt ({why}): moving it aside to {} and building it again from the transcripts",
            self.kept_path().display()
        );
        let kept = self.kept_path();
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", kept.display()));
        }
        let moved = std::fs::rename(&self.path, &kept);
        if let Err(e) = &moved
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(format!("it's corrupt ({why}), and moving it aside failed: {e}"));
        }
        let wal = format!("{}-wal", self.path.display());
        if moved.is_ok() {
            let _ = std::fs::rename(&wal, format!("{}-wal", kept.display()));
        }
        // What's left of the old one's log and shared memory would be read into the new database.
        let _ = std::fs::remove_file(&wal);
        let _ = std::fs::remove_file(format!("{}-shm", self.path.display()));
        let conn =
            open_db(&self.path).map_err(|e| format!("it was corrupt ({why}), and a new one can't be opened: {e}"))?;
        let mut st = self.state.lock().expect("index state");
        let again = st.repaired.as_ref().is_some_and(|r| r.at.elapsed() < CORRUPT_AGAIN);
        st.repaired = Some(Repair { at: Instant::now(), when: jiff::Timestamp::now(), why: why.to_string(), again });
        st.corrupt = None;
        st.caught_up = false;
        st.ever_caught_up = false;
        st.behind_since = None;
        st.last_progress = None;
        Ok(conn)
    }

    /// Where a corrupt index is kept: `transcript-index.corrupt.db` beside it.
    fn kept_path(&self) -> PathBuf {
        self.path.with_file_name("transcript-index.corrupt.db")
    }

    /// The kept copy of a corrupt index, removed once it's older than [`CORRUPT_KEPT`].
    fn forget_kept(&self) {
        let kept = self.kept_path();
        let old = std::fs::metadata(&kept)
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|age| age > CORRUPT_KEPT));
        if old {
            for suffix in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{}{suffix}", kept.display()));
            }
        }
    }

    /// This index's own salt for the fingerprint of the secrets its rows were scrubbed with (kept in it, made once).
    pub fn salt(&self) -> Vec<u8> {
        let Ok(conn) = self.conn.lock() else { return vec![] };
        let Some(conn) = conn.as_ref() else { return vec![] };
        if let Ok(Some(s)) = meta(conn, "salt")
            && let Ok(b) = hex::decode(&s)
        {
            return b;
        }
        let salt = fleetlayer_secrets::scrub::Scrubber::new_salt().to_vec();
        let _ = set_meta(conn, "salt", &hex::encode(&salt));
        salt
    }

    /// A connection for one search: read-only, waiting at most [`READ_WAIT`] on a lock.
    fn reader(&self) -> rusqlite::Result<Connection> {
        let conn = Connection::open_with_flags(
            &self.path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(READ_WAIT)?;
        Ok(conn)
    }

    fn is_open(&self) -> bool {
        self.state.lock().expect("index state").open
    }

    fn set_open(&self, open: bool) {
        self.state.lock().expect("index state").open = open;
    }

    /// Whether a search can use it: it's open and its last round read everything there was.
    pub fn ready(&self) -> bool {
        let st = self.state.lock().expect("index state");
        st.open && st.caught_up
    }

    /// One round: read what's new in `files` (scrubbing each text with `scrub`), forget the files that are gone.
    /// Answers whether everything there was got read.
    pub fn round(
        &self,
        files: &[ext::TranscriptFile],
        home: &str,
        scrub: &dyn Fn(&str) -> String,
        generation: &str,
    ) -> Result<bool, String> {
        if !self.config.enabled {
            return Ok(false);
        }
        self.forget_kept();
        let mut conn = self.conn.lock().map_err(|_| "the index's lock is poisoned".to_string())?;
        // One that couldn't be opened (or rebuilt) before is tried again.
        if conn.is_none() {
            *conn = Some(self.connect()?);
            self.set_open(true);
        }
        let flagged = self.state.lock().expect("index state").corrupt.take();
        let why = match flagged {
            Some(why) => why,
            None => match self.round_once(conn.as_mut().expect("opened above"), files, home, scrub, generation) {
                Ok(all) => return Ok(all),
                Err(f) if f.corrupt => f.why,
                Err(f) => return Err(f.why),
            },
        };
        // Corrupt: closed, moved aside, and built again from this round on.
        *conn = None;
        self.set_open(false);
        *conn = Some(self.repair(&why)?);
        self.set_open(true);
        self.round_once(conn.as_mut().expect("rebuilt"), files, home, scrub, generation).map_err(|f| f.why)
    }

    /// The database opened, or, when it's too damaged to open, moved aside and opened new.
    fn connect(&self) -> Result<Connection, String> {
        match open_db(&self.path) {
            Err(e) if corrupt(&e) => self.repair(&e.to_string()),
            r => r.map_err(|e| format!("can't open {}: {e}", self.path.display())),
        }
    }

    fn round_once(
        &self,
        conn: &mut Connection,
        files: &[ext::TranscriptFile],
        home: &str,
        scrub: &dyn Fn(&str) -> String,
        generation: &str,
    ) -> Result<bool, Failure> {
        let mut budget = self.round_bytes;
        let mut all = true;
        let mut files_left = 0u64;
        // Rows stored from here on are scrubbed with this round's secrets.
        let stored_before: i64 =
            conn.query_row("SELECT COALESCE(MAX(rowid), 0) FROM msgs", [], |r| r.get(0)).unwrap_or(i64::MAX);
        // Rows deleted or rewritten this round: their old text is wiped from the file at the end.
        let mut wipe = false;
        let listed: std::collections::HashSet<&str> = files.iter().map(|f| f.path.as_str()).collect();
        for f in files.iter().filter(|f| fleetlayer_timeline::reads(&f.format)) {
            if budget == 0 {
                // Not reached this round: counted as left only if it has unread lines.
                if has_unread(conn, f) {
                    all = false;
                    files_left += 1;
                }
                continue;
            }
            match index_file(conn, f, home, self.config.tool_output, scrub, &mut budget, &mut wipe) {
                Ok(done) => {
                    all &= done;
                    files_left += u64::from(!done);
                }
                Err(e) => return Err(Failure::of(&e, format!("{}: {e}", f.path))),
            }
        }
        let read = self.round_bytes - budget;
        wipe |= forget_gone(conn, &listed).map_err(|e| Failure::of(&e, e.to_string()))?;
        // Rows stored before a secret was delivered: scrubbed with the secrets the node holds now.
        let files_read = all;
        let (done, changed, rescrubbed) = rescrub(conn, generation, scrub, stored_before)
            .map_err(|e| Failure::of(&e, format!("scrubbing stored rows again: {e}")))?;
        all &= done;
        let pending = std::mem::take(&mut self.state.lock().expect("index state").wipe_pending);
        if wipe || changed || pending {
            let wiped =
                wipe_old(conn).map_err(|e| Failure::of(&e, format!("wiping rewritten rows from the file: {e}")))?;
            if !wiped {
                tracing::warn!(
                    "a search kept the transcript index's old rows from being wiped: the next round tries again"
                );
                self.state.lock().expect("index state").wipe_pending = true;
            }
        }
        let rows = conn.query_row("SELECT COUNT(*) FROM msgs", [], |r| r.get::<_, i64>(0)).unwrap_or(0).max(0) as u64;
        let size = std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0)
            + std::fs::metadata(self.path.with_extension("db-wal")).map(|m| m.len()).unwrap_or(0);
        let now = Instant::now();
        let mut st = self.state.lock().expect("index state");
        let minutes = st.last_round.map(|t| now.duration_since(t).as_secs_f64() / 60.0).unwrap_or(0.0);
        st.rows_per_minute =
            if minutes > 0.0 { (rows.saturating_sub(st.rows) as f64 / minutes).round() as u64 } else { 0 };
        st.last_round = Some(now);
        st.caught_up = all;
        st.ever_caught_up |= all;
        // Progress: lines read or rows scrubbed again. Falling behind starts the clock too.
        if all || read > 0 || rescrubbed > 0 || st.last_progress.is_none() {
            st.last_progress = Some(now);
        }
        // Behind on the transcripts after having caught up: a steady stream it can't keep up with. Scrubbing stored
        // rows again isn't that.
        st.behind_since = if files_read || !st.ever_caught_up { None } else { st.behind_since.or(Some(now)) };
        st.error = None;
        st.size = size;
        st.rows = rows;
        st.files_left = files_left;
        st.rescrubbing = !done;
        Ok(all)
    }

    /// A round failed: said on the node's health until one succeeds.
    pub fn failed(&self, why: String) {
        let mut st = self.state.lock().expect("index state");
        st.error = Some(why);
        st.caught_up = false;
    }

    /// Search for `text` (words and "quoted phrases"): the best `limit` hits, at most `per` in one transcript, each
    /// excerpt passed through `scrub` again.
    pub fn search(
        &self,
        text: &str,
        limit: usize,
        per: usize,
        scrub: &dyn Fn(&str) -> String,
    ) -> Result<Vec<Found>, String> {
        let Some(expr) = match_expression(text) else { return Ok(vec![]) };
        if !self.is_open() {
            return Err("the index isn't open".into());
        }
        // Its own read-only connection, never the rounds' one: a round holds that for as long as it reads (up to
        // ROUND_BYTES, and a re-scrub), and searches waited behind it (sc-12752). WAL lets a reader in during a write.
        let conn = self.reader().map_err(|e| e.to_string())?;
        let now = jiff::Timestamp::now();
        let mut found = match query(&conn, &expr) {
            Ok(found) => found,
            Err(e) => {
                // Found corrupt: the next round rebuilds it, and searches scan the transcripts until it has.
                if corrupt(&e) {
                    let mut st = self.state.lock().expect("index state");
                    st.corrupt = Some(e.to_string());
                    st.caught_up = false;
                }
                return Err(e.to_string());
            }
        };
        // The whole text scrubbed first, then cut: a secret is never cut in two before it's looked for.
        let words = query_words(text);
        for f in &mut found {
            f.score *= recency(f.at.as_deref(), now);
            f.excerpt = excerpt_around(&scrub(&f.excerpt), &words);
        }
        found.sort_by(|a, b| b.score.total_cmp(&a.score));
        let mut per_file: std::collections::HashMap<(String, Option<String>), usize> = Default::default();
        let mut out = vec![];
        for f in found {
            let n = per_file.entry((f.session_id.clone(), f.agent_id.clone())).or_default();
            if *n >= per {
                continue;
            }
            *n += 1;
            out.push(f);
            if out.len() >= limit {
                break;
            }
        }
        Ok(out)
    }

    /// What's wrong with the index, for the node's health.
    pub fn problems(&self) -> Vec<String> {
        if !self.config.enabled {
            return vec![];
        }
        let st = self.state.lock().expect("index state");
        let mut out = vec![];
        if let Some(e) = &st.error {
            out.push(format!("the transcript index is failing ({e}): searches scan the transcripts instead"));
        }
        // Rebuilt twice within a day: something keeps damaging it, which another rebuild won't fix.
        if let Some(r) = &st.repaired
            && r.again
            && r.at.elapsed() < CORRUPT_AGAIN
        {
            out.push(format!(
                "the transcript index went corrupt again within a day of its last rebuild (latest at {}: {}): it was \
                 rebuilt, and the last corrupt copy is kept as {} for a look at the disk or whatever else writes to it",
                r.when,
                r.why,
                self.kept_path().display()
            ));
        }
        // Building a big history, or scrubbing it again, takes as long as it takes: only a stall is a problem.
        if !st.caught_up
            && let Some(at) = st.last_progress
            && at.elapsed() > BEHIND_TOO_LONG
        {
            out.push(format!(
                "the transcript index has made no progress for {} minutes ({} transcripts left to read): searches \
                 scan the transcripts instead",
                at.elapsed().as_secs() / 60,
                st.files_left
            ));
        } else if let Some(since) = st.behind_since
            && since.elapsed() > BEHIND_TOO_LONG
        {
            out.push(format!(
                "the transcript index has been behind the transcripts for {} minutes since it caught up ({} \
                 transcripts left to read, {} rows a minute)",
                since.elapsed().as_secs() / 60,
                st.files_left,
                st.rows_per_minute
            ));
        }
        let max = self.config.max_size_mb << 20;
        if st.size > max {
            out.push(format!(
                "the transcript index is {} MB, over its {} MB (transcript_index.max_size_mb)",
                st.size >> 20,
                self.config.max_size_mb
            ));
        }
        out
    }

    /// For the node's status reading: whether it's on, caught up, its size and rows.
    pub fn detail(&self) -> serde_json::Value {
        let open = self.is_open();
        let st = self.state.lock().expect("index state");
        serde_json::json!({
            "enabled": self.config.enabled && open,
            // The last time it was found corrupt and rebuilt since the node started, and why.
            "repaired": st.repaired.as_ref().map(|r| serde_json::json!({"at": r.when, "why": r.why})),
            "caughtUp": st.caught_up,
            // Not caught up since the node started: a first index or a rebuild, said here rather than as a problem.
            "building": !st.caught_up && !st.ever_caught_up,
            "rescrubbing": st.rescrubbing,
            "filesLeft": st.files_left,
            "rowsPerMinute": st.rows_per_minute,
            "sizeBytes": st.size,
            "rows": st.rows,
            "toolOutput": self.config.tool_output,
        })
    }
}

/// The rows of the index that match `expr`, best first, before they're ranked again. A row that fails to read is
/// left out, unless the database is corrupt.
fn query(conn: &Connection, expr: &str) -> rusqlite::Result<Vec<Found>> {
    let mut stmt = conn.prepare(
        "SELECT session_id, agent_id, offset, kind, at, text, bm25(msgs)
         FROM msgs WHERE msgs MATCH ?1 ORDER BY bm25(msgs) LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![expr, QUERY_ROWS as i64], |r| {
        Ok(Found {
            session_id: r.get(0)?,
            agent_id: r.get::<_, Option<String>>(1)?.filter(|a| !a.is_empty()),
            offset: r.get::<_, i64>(2)?.max(0) as u64,
            kind: r.get(3)?,
            at: r.get::<_, Option<String>>(4)?.filter(|a| !a.is_empty()),
            excerpt: r.get(5)?,
            score: -r.get::<_, f64>(6)?,
        })
    })?;
    let mut found = vec![];
    for row in rows {
        match row {
            Ok(f) => found.push(f),
            Err(e) if corrupt(&e) => return Err(e),
            Err(_) => {}
        }
    }
    Ok(found)
}

/// Whether SQLite says the database is damaged (`SQLITE_CORRUPT`, FTS5's "corruption on page …" included, or
/// `SQLITE_NOTADB`): what rebuilding it fixes, unlike a full disk or a lock.
fn corrupt(e: &rusqlite::Error) -> bool {
    matches!(e.sqlite_error_code(), Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase))
}

/// Why a round failed, and whether rebuilding the index is the cure.
struct Failure {
    why: String,
    corrupt: bool,
}

impl Failure {
    fn of(e: &rusqlite::Error, why: String) -> Failure {
        Failure { why, corrupt: corrupt(e) }
    }
}

fn open_db(path: &Path) -> rusqlite::Result<Connection> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let conn = Connection::open(path)?;
    // The checkpoint that wipes rewritten rows waits this long for searches reading (each takes milliseconds).
    conn.busy_timeout(WRITE_WAIT)?;
    // Only this user reads it: it holds what the agents said.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA secure_delete = ON;
         CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS files (
             path TEXT PRIMARY KEY, session_id TEXT NOT NULL, agent_id TEXT, epoch TEXT, indexed INTEGER NOT NULL);
         CREATE VIRTUAL TABLE IF NOT EXISTS msgs USING fts5(
             text, session_id UNINDEXED, agent_id UNINDEXED, path UNINDEXED, offset UNINDEXED, kind UNINDEXED,
             at UNINDEXED, tokenize = 'unicode61 remove_diacritics 2');
         INSERT INTO msgs (msgs, rank) VALUES ('secure-delete', 1);",
    )?;
    // A node that stopped before a wipe finished (a search held the checkpoint off, then a crash) leaves rewritten
    // rows' old text in the WAL: wiped here, before anything reads it.
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    Ok(conn)
}

/// Read what's new in one file into the index, within `budget` bytes. True when it read to the end.
fn index_file(
    conn: &mut Connection,
    f: &ext::TranscriptFile,
    home: &str,
    tool_output: bool,
    scrub: &dyn Fn(&str) -> String,
    budget: &mut u64,
    wipe: &mut bool,
) -> rusqlite::Result<bool> {
    let Ok(meta) = std::fs::metadata(&f.path) else { return Ok(true) };
    let len = meta.len();
    let epoch = crate::transcripts::epoch(Path::new(&f.path));
    let known: Option<(Option<String>, i64)> = conn
        .query_row("SELECT epoch, indexed FROM files WHERE path = ?1", [&f.path], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let tx = conn.transaction()?;
    let mut from = match known {
        // The same transcript, grown or not.
        Some((e, at)) if e == epoch && at as u64 <= len => at as u64,
        // Replaced, cut shorter, or new: from the start.
        Some(_) => {
            tx.execute("DELETE FROM msgs WHERE path = ?1", [&f.path])?;
            *wipe = true;
            0
        }
        None => 0,
    };
    if from >= len {
        tx.commit()?;
        return Ok(true);
    }
    let Ok(file) = std::fs::File::open(&f.path) else { return Ok(true) };
    let mut r = std::io::BufReader::new(file);
    if r.seek(std::io::SeekFrom::Start(from)).is_err() {
        return Ok(true);
    }
    let cx = fleetlayer_timeline::Context { format: &f.format, home, subagent: f.agent_id.is_some() };
    let agent = f.agent_id.clone().unwrap_or_default();
    let mut line = Vec::new();
    let mut done = true;
    {
        let mut insert = tx.prepare(
            "INSERT INTO msgs (text, session_id, agent_id, path, offset, kind, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        loop {
            if *budget == 0 {
                done = false;
                break;
            }
            line.clear();
            let n = match r.read_until(b'\n', &mut line) {
                Ok(n) => n,
                Err(_) => break,
            };
            // The end, or a line still being written: carry on from its start next round.
            if n == 0 || line.last() != Some(&b'\n') {
                break;
            }
            let at = from;
            from += n as u64;
            *budget = budget.saturating_sub(n as u64);
            if n > LINE_MAX {
                continue;
            }
            let Ok(record) = serde_json::from_slice::<serde_json::Value>(&line) else { continue };
            for item in fleetlayer_timeline::items(cx, &record, at) {
                let Some(text) = indexed_text(&item, tool_output) else { continue };
                let text = scrub(&text);
                if text.trim().is_empty() {
                    continue;
                }
                insert.execute(params![
                    text,
                    f.session_id,
                    agent,
                    f.path,
                    at as i64,
                    item.kind.name(),
                    item.at.clone().unwrap_or_default()
                ])?;
            }
        }
    }
    tx.execute(
        "INSERT INTO files (path, session_id, agent_id, epoch, indexed) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (path) DO UPDATE SET epoch = excluded.epoch, indexed = excluded.indexed",
        params![f.path, f.session_id, agent, epoch, from as i64],
    )?;
    tx.commit()?;
    // Not done only when the round's budget ran out. A last line still being written (or never finished) is read
    // next time it ends; it doesn't keep the index from being caught up.
    Ok(done)
}

/// Whether a transcript has lines the index hasn't read (or was replaced): what a round that didn't reach it leaves.
fn has_unread(conn: &Connection, f: &ext::TranscriptFile) -> bool {
    let Ok(meta) = std::fs::metadata(&f.path) else { return false };
    let known: Option<(Option<String>, i64)> = conn
        .query_row("SELECT epoch, indexed FROM files WHERE path = ?1", [&f.path], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .ok()
        .flatten();
    match known {
        Some((e, at)) => e != crate::transcripts::epoch(Path::new(&f.path)) || (at as u64) < meta.len(),
        None => meta.len() > 0,
    }
}

/// What of a timeline item goes in the index: the person's, a peer's and the agent's words, a tool call's name, and a
/// tool's answer only when `tool_output` is on.
fn indexed_text(item: &fleetlayer_timeline::Item, tool_output: bool) -> Option<String> {
    use fleetlayer_timeline::Kind;
    match item.kind {
        Kind::User | Kind::Peer | Kind::Assistant => item.text.clone(),
        Kind::Tool => item.tool.as_ref().and_then(|t| t.name.clone()),
        Kind::Result if tool_output => item.text.clone(),
        _ => None,
    }
}

fn meta(conn: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0)).optional()
}

fn set_meta(conn: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        [key, value],
    )
    .map(|_| ())
}

/// Scrub the stored rows again with the secrets of `generation`, [`RESCRUB_ROWS`] a round, from where the last round
/// stopped (from the start again if the secrets changed meanwhile). Only rows stored before `generation` was first
/// seen (`stored_before`, the newest row before the round that started the pass): rows stored since were scrubbed with
/// it already, so a first index of a big history isn't scrubbed twice.
/// Answers whether every row has been, whether any changed, and how many rows this round looked at.
fn rescrub(
    conn: &mut Connection,
    generation: &str,
    scrub: &dyn Fn(&str) -> String,
    stored_before: i64,
) -> rusqlite::Result<(bool, bool, usize)> {
    if meta(conn, "scrubbed_with")?.as_deref() == Some(generation) {
        return Ok((true, false, 0));
    }
    let (from, until): (i64, i64) =
        match (meta(conn, "rescrub_with")?, meta(conn, "rescrub_from")?, meta(conn, "rescrub_until")?) {
            (Some(g), Some(f), Some(u)) if g == generation => (f.parse().unwrap_or(0), u.parse().unwrap_or(i64::MAX)),
            // A new pass: the rows stored before this round (those since were stored with this generation's secrets).
            _ => (0, stored_before),
        };
    let rows: Vec<(i64, String)> = {
        let mut stmt =
            conn.prepare("SELECT rowid, text FROM msgs WHERE rowid > ?1 AND rowid <= ?2 ORDER BY rowid LIMIT ?3")?;
        stmt.query_map(params![from, until, RESCRUB_ROWS as i64], |r| Ok((r.get(0)?, r.get(1)?)))?
            .filter_map(Result::ok)
            .collect()
    };
    let tx = conn.transaction()?;
    let mut changed = false;
    for (id, text) in &rows {
        let clean = scrub(text);
        if &clean != text {
            tx.execute("UPDATE msgs SET text = ?1 WHERE rowid = ?2", params![clean, id])?;
            changed = true;
        }
    }
    let done = rows.len() < RESCRUB_ROWS;
    if done {
        set_meta(&tx, "scrubbed_with", generation)?;
        tx.execute("DELETE FROM meta WHERE key IN ('rescrub_with', 'rescrub_from', 'rescrub_until')", [])?;
    } else if let Some((last, _)) = rows.last() {
        set_meta(&tx, "rescrub_with", generation)?;
        set_meta(&tx, "rescrub_from", &last.to_string())?;
        set_meta(&tx, "rescrub_until", &until.to_string())?;
    }
    tx.commit()?;
    Ok((done, changed, rows.len()))
}

/// `optimize` merges its segments into one, dropping the old tokens; a checkpoint empties the write-ahead log.
/// Whether the checkpoint finished: a search reading the old pages can keep it from it (the busy column).
fn wipe_old(conn: &Connection) -> rusqlite::Result<bool> {
    conn.execute("INSERT INTO msgs (msgs) VALUES ('optimize')", [])?;
    let busy: i64 = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
    Ok(busy == 0)
}

/// Forget the files no harness lists any more (transcripts removed with their retention).
fn forget_gone(conn: &mut Connection, listed: &std::collections::HashSet<&str>) -> rusqlite::Result<bool> {
    let known: Vec<String> = {
        let mut stmt = conn.prepare("SELECT path FROM files")?;
        stmt.query_map([], |r| r.get(0))?.filter_map(Result::ok).collect()
    };
    let gone: Vec<&String> = known.iter().filter(|p| !listed.contains(p.as_str())).collect();
    if gone.is_empty() {
        return Ok(false);
    }
    let tx = conn.transaction()?;
    for p in gone {
        tx.execute("DELETE FROM msgs WHERE path = ?1", [p])?;
        tx.execute("DELETE FROM files WHERE path = ?1", [p])?;
    }
    tx.commit()?;
    Ok(true)
}

/// A search's text as an FTS5 query of plain words and "quoted phrases", every one of them required: never FTS5's own
/// operators, columns or prefixes, whatever the text says. None when there's nothing to look for.
pub fn match_expression(text: &str) -> Option<String> {
    let mut terms = vec![];
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('"') {
            let (phrase, next) = match after.find('"') {
                Some(i) => (&after[..i], &after[i + 1..]),
                None => (after, ""),
            };
            terms.extend(quoted(phrase));
            rest = next;
            continue;
        }
        let end = rest.find(|c: char| c.is_whitespace() || c == '"').unwrap_or(rest.len());
        terms.extend(quoted(&rest[..end]));
        rest = rest[end..].trim_start_matches(char::is_whitespace);
    }
    (!terms.is_empty()).then(|| terms.join(" "))
}

/// How much text an excerpt shows on each side of what was found.
const EXCERPT_SIDE: usize = 160;

/// The words of a search's text, lower case, as [`match_expression`] reads them.
fn query_words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

/// The text around the first of `words` in `text`, [`EXCERPT_SIDE`] characters each side, `…` where it's cut. The
/// start when none is found (a word FTS5 matched by its folded form).
fn excerpt_around(text: &str, words: &[String]) -> String {
    let lower = text.to_lowercase();
    let at = words.iter().filter_map(|w| lower.find(w.as_str())).min().unwrap_or(0);
    // `lower` may differ in length from `text` for a few characters: count characters, not bytes.
    let at_char = lower[..at.min(lower.len())].chars().count();
    let chars: Vec<char> = text.chars().collect();
    let from = at_char.saturating_sub(EXCERPT_SIDE);
    let to = (at_char + EXCERPT_SIDE).min(chars.len());
    let mut out: String = chars[from..to].iter().collect();
    if from > 0 {
        out.insert(0, '…');
    }
    if to < chars.len() {
        out.push('…');
    }
    out
}

/// A term FTS5 reads as plain text: its words, quoted, or None when it has none. One that ends in an ID's start (a
/// commit's first characters, a session ID's first part) matches as a prefix, so `4c18` finds `4c186805`.
fn quoted(t: &str) -> Option<String> {
    let words: Vec<&str> = t.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let last = words.last()?;
    let prefix = if looks_like_id(last) { "*" } else { "" };
    Some(format!("\"{}\"{prefix}", words.join(" ")))
}

/// Whether a word reads as (the start of) an ID: at least four characters, letters and digits both, nothing else.
fn looks_like_id(w: &str) -> bool {
    w.chars().count() >= 4
        && w.chars().all(|c| c.is_ascii_alphanumeric())
        && w.chars().any(|c| c.is_ascii_digit())
        && w.chars().any(|c| c.is_ascii_alphabetic())
}

/// The longest run of encoding characters kept whole: an ID (a SHA-256 in hex is 64) stays searchable, a blob doesn't.
const BLOB_MIN: usize = 65;

/// Text with its encoded data left out (base64 pictures, hex dumps, keys and tokens), each run replaced by `…`: a run
/// of at least [`BLOB_MIN`] letters, digits and `+/=_-` that holds letters and digits both, many different characters
/// and hardly any separators. A path or a long identifier made of words (`fleetlayer-node/src/index.rs`,
/// `a_long_snake_case_name`) stays, and so does padding (`xxxx…`). Left in,
/// a blob's fragments match short searches and fill the excerpts with noise.
pub fn without_blobs(text: &str) -> std::borrow::Cow<'_, str> {
    fn encoding(c: char) -> bool {
        c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=' | '_' | '-')
    }
    fn blob(run: &str) -> bool {
        let len = run.len();
        if len < BLOB_MIN {
            return false;
        }
        let digits = run.bytes().filter(u8::is_ascii_digit).count();
        let letters = run.bytes().filter(u8::is_ascii_alphabetic).count();
        let separators = run.bytes().filter(|b| matches!(b, b'/' | b'_' | b'-')).count();
        let mut seen = [false; 128];
        run.bytes().for_each(|b| seen[b as usize & 127] = true);
        let distinct = seen.iter().filter(|s| **s).count();
        digits > 0 && letters > 0 && separators * 10 <= len && distinct >= 10
    }
    let mut out: Option<String> = None;
    let mut kept = 0;
    let mut start: Option<usize> = None;
    for (i, c) in text.char_indices().chain(std::iter::once((text.len(), ' '))) {
        match (encoding(c) && i < text.len(), start) {
            (true, None) => start = Some(i),
            (false, Some(from)) => {
                if blob(&text[from..i]) {
                    let o = out.get_or_insert_with(|| String::with_capacity(text.len()));
                    o.push_str(&text[kept..from]);
                    o.push('…');
                    kept = i;
                }
                start = None;
            }
            _ => {}
        }
    }
    match out {
        Some(mut o) => {
            o.push_str(&text[kept..]);
            std::borrow::Cow::Owned(o)
        }
        None => std::borrow::Cow::Borrowed(text),
    }
}

/// A nudge to what was said recently: up to half as much again for today, fading over a couple of weeks.
fn recency(at: Option<&str>, now: jiff::Timestamp) -> f64 {
    let Some(t) = at.and_then(|a| a.parse::<jiff::Timestamp>().ok()) else { return 1.0 };
    let days = now.duration_since(t).as_secs_f64().max(0.0) / 86_400.0;
    1.0 + 0.5 * (-days / 14.0).exp()
}

/// Keep indexing this node's transcripts every [`EVERY`].
pub async fn run(node: std::sync::Arc<crate::Node>) {
    if !node.transcript_index.config.enabled {
        return;
    }
    // Rounds run on a thread of their own at low priority, so a big build gives way to everything else on the machine.
    let (jobs, rx) = std::sync::mpsc::channel::<Box<dyn FnOnce() + Send>>();
    let worker = std::thread::Builder::new().name("transcript-index".into()).spawn(move || {
        lower_priority();
        for job in rx {
            job();
        }
    });
    if let Err(e) = worker {
        node.transcript_index.failed(format!("can't start its thread: {e}"));
        return;
    }
    let mut power = Power::default();
    loop {
        let files = crate::transcripts::listed_files(&node).await;
        node.secrets.refresh();
        // The scrubber and the fingerprint of its secrets from one snapshot: rows are marked scrubbed with exactly
        // the secrets they were scrubbed with.
        let scrubber = node.secrets.scrubber();
        // `blobs1`: rows stored before encoded data was left out are cleaned of it once, as for a new secret.
        let generation = format!("{}+blobs1", scrubber.fingerprint(&node.transcript_index.salt()));
        let home = node.home.to_string_lossy().into_owned();
        let index = node.transcript_index.clone();
        let (tx, done) = tokio::sync::oneshot::channel();
        let job = Box::new(move || {
            let scrub = |t: &str| without_blobs(&scrubber.scrub(t).0).into_owned();
            let _ = tx.send(index.round(&files, &home, &scrub, &generation));
        });
        let result = match jobs.send(job) {
            Ok(()) => done.await.map_err(|_| "its thread stopped".to_string()),
            Err(_) => Err("its thread stopped".to_string()),
        };
        let pause = match &result {
            Ok(Ok(false)) if power.gentle() => GENTLE_PAUSE,
            Ok(Ok(false)) => BEHIND_PAUSE,
            _ => EVERY,
        };
        match result {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => {
                tracing::warn!("the transcript index's round failed: {e}");
                node.transcript_index.failed(e);
            }
            Err(e) => node.transcript_index.failed(format!("its round stopped: {e}")),
        }
        tokio::time::sleep(pause).await;
    }
}

/// The calling thread at low priority. On Linux: nice 10 and the idle I/O class, set on the thread's own ID with `renice`
/// and `ionice` (this crate has no unsafe code). Elsewhere it isn't lowered; going gently on battery or a busy machine
/// ([`Power`]) is what keeps it out of the way there.
fn lower_priority() {
    #[cfg(target_os = "linux")]
    {
        let tid = std::fs::read_link("/proc/thread-self")
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .filter(|t| t.chars().all(|c| c.is_ascii_digit()));
        let Some(tid) = tid else { return };
        for (cmd, args) in [("renice", vec!["-n", "10", "-p", &tid]), ("ionice", vec!["-c", "3", "-p", &tid])] {
            let ok = std::process::Command::new(cmd)
                .args(&args)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            if !ok {
                tracing::debug!(cmd, "the transcript index couldn't lower its priority");
            }
        }
    }
}

/// Whether to go gently: on battery (checked once a minute) or the machine busy with other work (every 10 seconds).
#[derive(Default)]
struct Power {
    battery_checked: Option<Instant>,
    battery: bool,
    load_checked: Option<Instant>,
    busy: bool,
}

impl Power {
    fn gentle(&mut self) -> bool {
        if self.battery_checked.is_none_or(|t| t.elapsed() > Duration::from_secs(60)) {
            self.battery = on_battery();
            self.battery_checked = Some(Instant::now());
        }
        if self.load_checked.is_none_or(|t| t.elapsed() > Duration::from_secs(10)) {
            self.busy = load().is_some_and(|l| l > BUSY_LOAD);
            self.load_checked = Some(Instant::now());
        }
        self.battery || self.busy
    }
}

/// The one-minute load average: `/proc/loadavg` on Linux, `sysctl vm.loadavg` on macOS (`{ 1.23 1.10 1.00 }`).
fn load() -> Option<f64> {
    #[cfg(target_os = "macos")]
    let text = std::process::Command::new("sysctl")
        .args(["-n", "vm.loadavg"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())?;
    #[cfg(not(target_os = "macos"))]
    let text = std::fs::read_to_string("/proc/loadavg").ok()?;
    parse_load(&text)
}

fn parse_load(text: &str) -> Option<f64> {
    text.split_whitespace().find(|w| *w != "{").and_then(|w| w.parse().ok())
}

/// Whether the machine runs on its battery now (a desktop or server never does).
fn on_battery() -> bool {
    #[cfg(target_os = "linux")]
    {
        let Ok(dir) = std::fs::read_dir("/sys/class/power_supply") else { return false };
        let read = |p: std::path::PathBuf| std::fs::read_to_string(p).unwrap_or_default().trim().to_string();
        let mut battery = false;
        let mut mains_online = false;
        for e in dir.flatten() {
            match read(e.path().join("type")).as_str() {
                "Battery" => battery = true,
                "Mains" | "USB" => mains_online |= read(e.path().join("online")) == "1",
                _ => {}
            }
        }
        battery && !mains_online
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("pmset")
            .args(["-g", "batt"])
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("'Battery Power'"))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        false
    }
}

/// The hits a search of the index answers, as the protocol has them (the tab filled in by the caller).
pub fn hits(found: Vec<Found>) -> Vec<l::TranscriptHit> {
    found
        .into_iter()
        .map(|f| l::TranscriptHit {
            session_id: f.session_id,
            agent_id: f.agent_id,
            tab: None,
            offset: f.offset,
            kind: Some(f.kind),
            timestamp: f.at,
            excerpt: f.excerpt,
            score: Some((f.score * 1000.0).max(0.0).round() as u64),
            sealed: None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(dir: &Path, name: &str, lines: &[serde_json::Value]) -> ext::TranscriptFile {
        let path = dir.join(name);
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(&path, text).unwrap();
        ext::TranscriptFile {
            session_id: name.trim_end_matches(".jsonl").into(),
            agent_id: None,
            path: path.to_string_lossy().into_owned(),
            format: "claude-jsonl".into(),
        }
    }

    fn user(text: &str, at: &str) -> serde_json::Value {
        serde_json::json!({"type": "user", "timestamp": at, "message": {"role": "user", "content": text}})
    }

    fn assistant(text: &str, at: &str) -> serde_json::Value {
        serde_json::json!({"type": "assistant", "timestamp": at, "message": {"role": "assistant",
            "content": [{"type": "text", "text": text}]}})
    }

    fn tool(name: &str, output: &str, at: &str) -> Vec<serde_json::Value> {
        vec![
            serde_json::json!({"type": "assistant", "timestamp": at, "message": {"role": "assistant",
                "content": [{"type": "tool_use", "id": "t1", "name": name, "input": {"command": "cat x"}}]}}),
            serde_json::json!({"type": "user", "timestamp": at, "message": {"role": "user",
                "content": [{"type": "tool_result", "tool_use_id": "t1", "content": output}]}}),
        ]
    }

    fn scrub(t: &str) -> String {
        t.replace("hunter2", "[redacted]")
    }

    fn found(ix: &TranscriptIndex, q: &str) -> Vec<(String, String)> {
        ix.search(q, 50, 10, &scrub).unwrap().into_iter().map(|f| (f.session_id, f.kind)).collect()
    }

    /// What's said is found, ranked; tool output only when it's on; secrets never stored; new lines picked up where
    /// it stopped; a replaced or removed file forgotten (sc-8150).
    #[test]
    fn the_index_follows_transcripts_and_answers_ranked() {
        let dir = tempfile::tempdir().unwrap();
        let ix = TranscriptIndex::open(dir.path(), IndexConfig::default());
        let mut lines = vec![
            user("Deploy the billing service, the password is hunter2", "2026-12-01T10:00:00Z"),
            assistant("Deployed billing to production.", "2026-12-01T10:01:00Z"),
        ];
        lines.extend(tool("Bash", "billing logs: all green", "2026-12-01T10:02:00Z"));
        let a = file(dir.path(), "aaaa.jsonl", &lines);
        let b = file(dir.path(), "bbbb.jsonl", &[assistant("Nothing about that here.", "2026-11-01T10:00:00Z")]);
        assert!(ix.round(&[a.clone(), b.clone()], "", &scrub, "g1").unwrap(), "read to the end");
        assert!(ix.ready());

        let hits = found(&ix, "billing");
        assert_eq!(hits.len(), 2, "the person's and the agent's words, not the tool's output: {hits:?}");
        assert!(hits.iter().all(|(s, _)| s == "aaaa"));
        assert_eq!(found(&ix, "Bash"), [("aaaa".to_string(), "tool".to_string())], "a tool's name is indexed");
        assert!(found(&ix, "green").is_empty(), "tool output is off by default");
        // The secret was scrubbed before it was stored: it can't be found, and no excerpt holds it.
        assert!(found(&ix, "hunter2").is_empty());
        let all = ix.search("password", 10, 10, &|t: &str| t.to_string()).unwrap();
        assert!(all.iter().all(|f| !f.excerpt.contains("hunter2")), "{all:?}");
        // FTS5's own syntax is plain text here.
        assert!(found(&ix, "billing OR NEAR(x) text:*").is_empty());
        assert_eq!(found(&ix, "\"Deployed billing\"").len(), 1, "a quoted phrase");

        // A line added later is read from where the last round stopped, without reading the file again.
        let mut more = lines.clone();
        more.push(assistant("Rolled billing back.", "2026-12-01T11:00:00Z"));
        let a = file(dir.path(), "aaaa.jsonl", &more);
        ix.round(&[a.clone(), b.clone()], "", &scrub, "g1").unwrap();
        assert_eq!(found(&ix, "billing").len(), 3);
        assert_eq!(found(&ix, "Rolled").len(), 1);
        // A line still being written waits for its end.
        let path = a.path.clone();
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .and_then(|mut f| std::io::Write::write_all(&mut f, br#"{"type":"assistant","message":{"role":"assi"#))
            .unwrap();
        ix.round(&[a.clone(), b.clone()], "", &scrub, "g1").unwrap();
        assert_eq!(found(&ix, "billing").len(), 3);

        // A replaced transcript starts again; a removed one is forgotten.
        let a = file(dir.path(), "aaaa.jsonl", &[user("Something else entirely.", "2026-12-02T10:00:00Z")]);
        ix.round(&[a.clone(), b.clone()], "", &scrub, "g1").unwrap();
        assert!(found(&ix, "billing").is_empty());
        ix.round(&[b], "", &scrub, "g1").unwrap();
        assert!(found(&ix, "Something").is_empty());
        // What a replaced or forgotten file held is gone from the database's bytes too.
        for f in ["transcript-index.db", "transcript-index.db-wal"] {
            let bytes = std::fs::read(dir.path().join(f)).unwrap_or_default();
            for word in [&b"Rolled"[..], b"entirely"] {
                assert!(
                    !bytes.windows(word.len()).any(|w| w == word),
                    "{f} still holds {:?}",
                    String::from_utf8_lossy(word)
                );
            }
        }
        assert_eq!(ix.detail()["caughtUp"], true);
        assert!(ix.problems().is_empty());
    }

    /// A secret delivered after its text was indexed: once the node's secrets change, the stored rows are scrubbed
    /// again, so the database on disk doesn't keep it either (sc-8150 review).
    #[test]
    fn a_secret_delivered_later_is_scrubbed_from_the_stored_rows() {
        let dir = tempfile::tempdir().unwrap();
        let ix = TranscriptIndex::open(dir.path(), IndexConfig::default());
        let a =
            file(dir.path(), "eeee.jsonl", &[user("the deploy key is k3yvalue99 for prod", "2026-12-01T10:00:00Z")]);
        let none = |t: &str| t.to_string();
        ix.round(std::slice::from_ref(&a), "", &none, "before").unwrap();
        let stored = |ix: &TranscriptIndex| -> i64 {
            let conn = ix.conn.lock().unwrap();
            conn.as_ref()
                .unwrap()
                .query_row("SELECT COUNT(*) FROM msgs WHERE text LIKE '%k3yvalue99%'", [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(stored(&ix), 1, "not a secret yet");
        // The key is delivered to the node: the next round scrubs what's stored.
        let knows = |t: &str| t.replace("k3yvalue99", "[redacted]");
        assert!(ix.round(std::slice::from_ref(&a), "", &knows, "after").unwrap());
        assert_eq!(stored(&ix), 0, "the database no longer holds it");
        // Nor do the file's bytes: no old page, segment or log entry keeps it.
        for f in ["transcript-index.db", "transcript-index.db-wal", "transcript-index.db-shm"] {
            let bytes = std::fs::read(dir.path().join(f)).unwrap_or_default();
            assert!(!bytes.windows(10).any(|w| w == b"k3yvalue99"), "{f} still holds it");
        }
        assert_eq!(ix.search("deploy", 10, 10, &none).unwrap().len(), 1, "the row is still found by its other words");
        // The same secrets again: nothing more to do.
        let calls = std::cell::Cell::new(0);
        let counting = |t: &str| {
            calls.set(calls.get() + 1);
            t.to_string()
        };
        ix.round(&[a], "", &counting, "after").unwrap();
        assert_eq!(calls.get(), 0, "the stored rows aren't read again for the same secrets");
    }

    /// A round holds the index's connection while it reads and writes: a search reads through its own and answers
    /// meanwhile, from what was stored before the round (sc-12752: searches waited minutes behind a long round).
    #[test]
    fn a_search_answers_while_a_round_writes() {
        let dir = tempfile::tempdir().unwrap();
        let ix = TranscriptIndex::open(dir.path(), IndexConfig::default());
        let a = file(dir.path(), "ffff.jsonl", &[user("rotate the staging certificate", "2026-12-01T10:00:00Z")]);
        ix.round(&[a], "", &scrub, "g1").unwrap();
        let mut held = ix.conn.lock().unwrap();
        let tx = held.as_mut().unwrap().transaction().unwrap();
        tx.execute(
            "INSERT INTO msgs (text, session_id, agent_id, path, offset, kind, at) \
             VALUES ('certificate renewed', 'gggg', '', 'g', 0, 'assistant', '2026-12-01T11:00:00Z')",
            [],
        )
        .unwrap();
        let t = std::time::Instant::now();
        let got: Vec<String> =
            ix.search("certificate", 10, 3, &scrub).unwrap().into_iter().map(|f| f.session_id).collect();
        assert!(t.elapsed() < Duration::from_secs(1), "waited {:?} for the round", t.elapsed());
        assert_eq!(got, ["ffff"], "the round's rows aren't in yet");
        tx.commit().unwrap();
        drop(held);
        assert_eq!(found(&ix, "renewed").len(), 1, "and are once it's done");
    }

    #[test]
    fn tool_output_is_indexed_when_turned_on() {
        let dir = tempfile::tempdir().unwrap();
        let ix = TranscriptIndex::open(dir.path(), IndexConfig { tool_output: true, ..Default::default() });
        let a = file(
            dir.path(),
            "cccc.jsonl",
            &tool("Bash", "billing logs: all green, key hunter2", "2026-12-01T10:02:00Z"),
        );
        ix.round(&[a], "", &scrub, "g1").unwrap();
        assert_eq!(found(&ix, "green"), [("cccc".to_string(), "result".to_string())]);
        assert!(found(&ix, "hunter2").is_empty(), "scrubbed like the rest");
    }

    /// A round that can't read everything (here: a closed index) isn't caught up, a failure is a problem, and an
    /// index past its size is one too.
    #[test]
    fn its_health_says_when_it_fails_falls_behind_or_grows_too_big() {
        let dir = tempfile::tempdir().unwrap();
        let ix = TranscriptIndex::open(dir.path(), IndexConfig { max_size_mb: 0, ..Default::default() });
        let a = file(dir.path(), "dddd.jsonl", &[user("hello there", "2026-12-01T10:00:00Z")]);
        ix.round(&[a], "", &scrub, "g1").unwrap();
        assert!(ix.problems().iter().any(|p| p.contains("over its 0 MB")), "{:?}", ix.problems());
        ix.failed("disk full".into());
        assert!(!ix.ready());
        assert!(ix.problems().iter().any(|p| p.contains("failing (disk full)")), "{:?}", ix.problems());
        // Behind for long after having caught up: noticed, not only a dead indexer.
        ix.state.lock().unwrap().behind_since = Some(Instant::now() - Duration::from_secs(16 * 60));
        assert!(ix.problems().iter().any(|p| p.contains("behind the transcripts for 16 minutes since it caught up")));
        let off = TranscriptIndex::open(dir.path(), IndexConfig { enabled: false, ..Default::default() });
        assert!(!off.ready() && off.problems().is_empty());
    }

    /// A big history built a little each round is reported as building, with its progress, and never as a problem
    /// while it moves; one that stops moving is.
    #[test]
    fn a_slow_steady_build_is_healthy_and_a_stalled_one_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let mut ix = TranscriptIndex::open(dir.path(), IndexConfig::default());
        ix.round_bytes = 200;
        let lines: Vec<_> = (0..20).map(|i| user(&format!("message number {i}"), "2026-12-01T10:00:00Z")).collect();
        let a = file(dir.path(), "eeee.jsonl", &lines);
        let b = file(dir.path(), "ffff.jsonl", &lines);
        assert!(!ix.round(&[a.clone(), b.clone()], "", &scrub, "g1").unwrap());
        let d = ix.detail();
        assert_eq!(d["building"], true);
        assert_eq!(d["filesLeft"], 2, "{d}");
        // Building for an hour, but each round got further: healthy.
        {
            let mut st = ix.state.lock().unwrap();
            st.last_round = Some(Instant::now() - Duration::from_secs(60));
            st.last_progress = Some(Instant::now() - Duration::from_secs(3600));
        }
        assert!(!ix.round(&[a.clone(), b.clone()], "", &scrub, "g1").unwrap());
        assert!(ix.problems().is_empty(), "{:?}", ix.problems());
        assert!(ix.detail()["rowsPerMinute"].as_u64().unwrap() > 0);
        // Stalled: nothing read for 16 minutes while behind.
        ix.state.lock().unwrap().last_progress = Some(Instant::now() - Duration::from_secs(16 * 60));
        let p = ix.problems();
        assert!(p.iter().any(|p| p.contains("no progress for 16 minutes")), "{p:?}");
        // It finishes: caught up, no problem, no longer building.
        ix.round_bytes = ROUND_BYTES;
        assert!(ix.round(&[a, b], "", &scrub, "g1").unwrap());
        assert!(ix.problems().is_empty() && ix.ready());
        assert_eq!(ix.detail()["building"], false);
    }

    /// A last line that never ends (a crashed write) doesn't keep the index from catching up.
    #[test]
    fn an_unfinished_last_line_doesnt_hold_it_behind() {
        let dir = tempfile::tempdir().unwrap();
        let ix = TranscriptIndex::open(dir.path(), IndexConfig::default());
        let a = file(dir.path(), "abab.jsonl", &[user("hello there", "2026-12-01T10:00:00Z")]);
        let mut f = std::fs::OpenOptions::new().append(true).open(&a.path).unwrap();
        std::io::Write::write_all(&mut f, b"{\"type\":\"user\",\"mess").unwrap();
        assert!(ix.round(&[a], "", &scrub, "g1").unwrap());
        assert!(ix.ready());
    }

    /// Rows stored with this generation's secrets aren't scrubbed again: a first build doesn't pay twice.
    #[test]
    fn rows_stored_with_the_current_secrets_arent_scrubbed_again() {
        let dir = tempfile::tempdir().unwrap();
        let ix = TranscriptIndex::open(dir.path(), IndexConfig::default());
        let a = file(dir.path(), "cdcd.jsonl", &[user("hello there", "2026-12-01T10:00:00Z")]);
        let calls = std::cell::Cell::new(0);
        let counting = |t: &str| {
            calls.set(calls.get() + 1);
            t.to_string()
        };
        ix.round(std::slice::from_ref(&a), "", &counting, "g1").unwrap();
        // The row was scrubbed once, when stored; the generation's pass looked at it no more.
        assert_eq!(calls.get(), 1);
        // New secrets: the stored row is scrubbed again, once.
        ix.round(&[a], "", &counting, "g2").unwrap();
        assert_eq!(calls.get(), 2);
    }

    /// Damage the index's FTS5 structure record from another connection, as a second writer or a bad disk would.
    fn corrupt_fts(dir: &Path) {
        let other = Connection::open(dir.join("transcript-index.db")).unwrap();
        other.execute("UPDATE msgs_data SET block = X'0102030405' WHERE id = 10", []).unwrap();
    }

    /// A corrupt index rebuilds itself (sc-10494): a round that finds it corrupt moves it aside, keeps one copy,
    /// builds it again from the transcripts in the same round, and says so once, in the status reading and not as a
    /// problem. A search that finds it corrupt first has the next round rebuild it. Corrupt again within a day is a
    /// problem.
    #[test]
    fn a_corrupt_index_is_moved_aside_and_built_again() {
        let dir = tempfile::tempdir().unwrap();
        let ix = TranscriptIndex::open(dir.path(), IndexConfig::default());
        let mut lines = vec![user("Deploy the billing service", "2026-12-01T10:00:00Z")];
        let a = file(dir.path(), "aaaa.jsonl", &lines);
        assert!(ix.round(std::slice::from_ref(&a), "", &scrub, "g1").unwrap());
        assert_eq!(found(&ix, "billing").len(), 1);

        // Found corrupt by a round with something new to store: rebuilt in that round, nothing lost.
        corrupt_fts(dir.path());
        lines.push(assistant("Deployed billing.", "2026-12-01T10:01:00Z"));
        let a = file(dir.path(), "aaaa.jsonl", &lines);
        assert!(ix.round(std::slice::from_ref(&a), "", &scrub, "g1").unwrap(), "rebuilt and caught up");
        assert!(ix.ready());
        assert_eq!(found(&ix, "billing").len(), 2, "built again from the transcript");
        assert!(dir.path().join("transcript-index.corrupt.db").exists(), "one copy kept");
        assert!(ix.problems().is_empty(), "a rebuild isn't a problem: {:?}", ix.problems());
        let d = ix.detail();
        assert!(d["repaired"]["why"].as_str().unwrap().contains("corrupt"), "{d}");
        assert_eq!(d["enabled"], true);
        let fresh = Connection::open(dir.path().join("transcript-index.db")).unwrap();
        let ok: String = fresh.query_row("PRAGMA integrity_check", [], |r| r.get(0)).unwrap();
        assert_eq!(ok, "ok");
        drop(fresh);

        // Found corrupt by a search: it answers an error (the node scans instead) and the next round rebuilds it,
        // within a day of the last rebuild, which is a problem.
        corrupt_fts(dir.path());
        assert!(ix.search("billing", 10, 10, &scrub).is_err());
        assert!(!ix.ready());
        assert!(ix.round(std::slice::from_ref(&a), "", &scrub, "g1").unwrap());
        assert_eq!(found(&ix, "billing").len(), 2);
        let p = ix.problems();
        assert!(p.iter().any(|p| p.contains("went corrupt again within a day")), "{p:?}");
        let kept = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with("transcript-index.corrupt.db"))
            .count();
        assert!((1..=3).contains(&kept), "one copy, with its log: {kept} files");

        // The kept copy goes once it's older than a week.
        let old = std::time::SystemTime::now() - CORRUPT_KEPT - Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(dir.path().join("transcript-index.corrupt.db"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        ix.round(&[a], "", &scrub, "g1").unwrap();
        assert!(!dir.path().join("transcript-index.corrupt.db").exists());
    }

    /// A file that isn't a database at all is moved aside when the node starts, and the index is built anew.
    #[test]
    fn an_index_too_damaged_to_open_is_built_anew() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("transcript-index.db"), "not a database at all ".repeat(500)).unwrap();
        let ix = TranscriptIndex::open(dir.path(), IndexConfig::default());
        assert!(ix.problems().is_empty(), "{:?}", ix.problems());
        assert!(ix.detail()["repaired"].is_object());
        let kept = std::fs::read_to_string(dir.path().join("transcript-index.corrupt.db")).unwrap();
        assert!(kept.starts_with("not a database"));
        let a = file(dir.path(), "abab.jsonl", &[user("hello there", "2026-12-01T10:00:00Z")]);
        assert!(ix.round(&[a], "", &scrub, "g1").unwrap());
        assert_eq!(found(&ix, "hello").len(), 1);
    }

    #[test]
    fn the_load_reads_on_linux_and_macos() {
        assert_eq!(parse_load("0.52 0.58 0.59 1/389 12345\n"), Some(0.52));
        assert_eq!(parse_load("{ 2.31 1.98 1.75 }\n"), Some(2.31));
        assert_eq!(parse_load(""), None);
    }

    #[test]
    fn a_query_is_only_ever_words_and_phrases() {
        assert_eq!(match_expression("billing deploy").as_deref(), Some("\"billing\" \"deploy\""));
        assert_eq!(match_expression("\"rolled back\" prod").as_deref(), Some("\"rolled back\" \"prod\""));
        assert_eq!(match_expression("a:b OR c*").as_deref(), Some("\"a b\" \"OR\" \"c\""));
        assert_eq!(match_expression("\"unclosed phrase").as_deref(), Some("\"unclosed phrase\""));
        assert_eq!(match_expression("*** ::"), None);
        assert_eq!(match_expression("say \"\"\"hi\"").as_deref(), Some("\"say\" \"hi\""));
        // The start of an ID matches as a prefix; words don't.
        assert_eq!(match_expression("commit 4c18").as_deref(), Some("\"commit\" \"4c18\"*"));
        assert_eq!(match_expression("3f2a-9b1c").as_deref(), Some("\"3f2a 9b1c\"*"));
        assert_eq!(match_expression("v2 deploy").as_deref(), Some("\"v2\" \"deploy\""));
    }

    /// Rows stored before encoded data was left out lose it once the generation changes: a piece of a blob no longer
    /// matches and no excerpt holds it, and an ID is found by its first characters.
    #[test]
    fn stored_blobs_are_cleaned_out_and_ids_match_by_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let ix = TranscriptIndex::open(dir.path(), IndexConfig::default());
        let blob = "0a1b2c3d4e5f6a7b8c9d".repeat(5);
        let a = file(
            dir.path(),
            "abab.jsonl",
            &[user(&format!("hexdump {blob} then commit 4c186805 shipped"), "2026-12-01T10:00:00Z")],
        );
        let none = |t: &str| t.to_string();
        ix.round(std::slice::from_ref(&a), "", &none, "g1").unwrap();
        assert_eq!(ix.search("0a1b2c3d4e5f", 10, 10, &none).unwrap().len(), 1, "before: the blob's start matches");
        let clean = |t: &str| without_blobs(t).into_owned();
        assert!(ix.round(std::slice::from_ref(&a), "", &clean, "g1+blobs1").unwrap());
        assert!(ix.search("0a1b2c3d4e5f", 10, 10, &none).unwrap().is_empty());
        let hits = ix.search("4c18", 10, 10, &none).unwrap();
        assert_eq!(hits.len(), 1, "a commit by its first characters");
        assert!(hits[0].excerpt.contains("hexdump … then commit 4c186805") && !hits[0].excerpt.contains("0a1b"));
    }

    /// Encoded data is left out, IDs and paths stay.
    #[test]
    fn blobs_are_left_out_and_ids_stay() {
        let png = format!("data:image/png;base64,iVBORw0KGgo{}AAAAASUVORK5CYII=", "AbC1+dE2/fG3hI4".repeat(20));
        assert_eq!(without_blobs(&format!("look: {png} done")), "look: data:image/png;base64,… done");
        let hex = "0123456789abcdef".repeat(8);
        assert_eq!(without_blobs(&format!("dump {hex}\nnext")), "dump …\nnext");
        // Base64url (`-` and `_`), and MIME's lines of 76.
        let url_safe = ["Zm9vYmFy", "YmF6_cXV4", "LXF1dXg-Y29y", "Z2U"].concat().repeat(3);
        assert_eq!(without_blobs(&url_safe), "…");
        let mime = "QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVphYmNkZWZnaGlqa2xtbm9wcXJzdHV2d3h5ejAxMjM0\nNTY3ODk=";
        assert_eq!(without_blobs(mime), "…\nNTY3ODk=");
        // Kept: a SHA-256, a UUID, a commit, a long path and a long name made of words, plain prose.
        for kept in [
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            "3f2a9b1c-5d6e-4f70-8a9b-0c1d2e3f4a5b",
            "commit 4c186805 landed",
            "crates/fleetlayer-node/src/index.rs and apps/mobile/shared/src/commonMain/kotlin/ai/fleetlayer/mobile/core/PlaneRoot.kt",
            "a_rather_long_snake_case_function_name_that_goes_on_for_quite_a_while_v2",
            "Deploy the billing service to production and check the logs.",
            format!("{}Sc-4242{}", "x".repeat(100), "y".repeat(100)).as_str(),
        ] {
            assert_eq!(without_blobs(kept), kept);
        }
    }
}
