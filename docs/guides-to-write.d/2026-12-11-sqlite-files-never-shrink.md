## A SQLite database file never shrinks on its own

- **What it is:** deleting rows (pruning old events, an audit log past its retention) frees pages that SQLite reuses,
  but without `auto_vacuum` the file stays at its high-water mark, so a size alert set on the file keeps firing after
  the pruning works. Turning `auto_vacuum` on for an existing database does nothing until a full `VACUUM`, which
  rewrites the file, holds the write lock throughout and needs room for a second copy. Connections opened before the
  `VACUUM` keep reporting the old mode, and their `incremental_vacuum` does nothing.
- **How it was solved:** new databases are created with `auto_vacuum = INCREMENTAL` (set before WAL mode, or it
  needs a `VACUUM` too); the background checkpoint task runs `PRAGMA incremental_vacuum(2048)` before each WAL
  checkpoint while more than 1,024 pages are free, and the checkpoint cuts the file once it has copied the step in.
  An old database is converted at start when small, otherwise by `fleetlayer-control vacuum` with the server stopped.
- **Where it lives now:** crates/fleetlayer-control/src/vacuum.rs, docs/guides/control-plane-container.md
  ("Backups and monitoring"). It belongs in a guide on running SQLite-backed services: alerting on size, retention,
  and the one-time conversion.
