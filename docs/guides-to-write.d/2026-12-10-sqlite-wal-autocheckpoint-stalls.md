## A one-row SQLite insert sometimes takes seconds

**What it is:** a server on SQLite in WAL mode with `synchronous = NORMAL` logs a single-row `INSERT` taking 1 to 3
seconds now and then, while the same statement usually takes well under a millisecond, and nothing else looks
slow. SQLite's automatic checkpoint (every 1,000 pages of WAL, about 4 MiB) runs inside the commit that crosses the
threshold: that commit copies the WAL into the database and fsyncs both files before it returns. With `NORMAL`,
those are the only fsyncs left, so a busy disk's whole cost lands on one unlucky request. On a copy of Fleetlayer's
production database, the inserts that ran a checkpoint were hundreds of times slower than the median, even on a
fast disk.

**How it was solved:** `PRAGMA wal_autocheckpoint = 0` on every connection of the pool, and a background task that
runs `PRAGMA wal_checkpoint(PASSIVE)` every few seconds on a connection taken out of the pool (sqlx's
`PoolConnection::detach`). A PASSIVE checkpoint never takes the write lock, so writers carry on meanwhile.
`journal_size_limit` cuts the WAL file back after it restarts. The task is watched: a health check fails when no
checkpoint has finished for five minutes or the WAL passes about 200 MiB (a long-open read, such as a backup copying
the file, keeps a checkpoint from finishing).

**Where it lives now:** `crates/fleetlayer-control/src/checkpoint.rs` and `db::open`. It belongs in a guide on
running the control plane: its database, backups and health.
