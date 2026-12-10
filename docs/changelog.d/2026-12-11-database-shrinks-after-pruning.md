- **The control plane's database file shrinks after pruning** (sc-12254). Pruning check events, tool connections and
  the audit log freed space that SQLite reused but never gave back, so the file stayed at its largest. A new database
  now has incremental `auto_vacuum`, and the server gives freed pages back a few MiB at a time in the background,
  next to its WAL checkpoints. An older database is converted by one rewrite: at start for a file up to 256 MiB,
  otherwise with `fleetlayer-control vacuum` while the server is stopped. `/healthz`'s `database` adds `freeBytes`
  and `autoVacuum`, warns while a database doesn't give pages back, and reports degraded when giving them back has
  failed for 5 minutes ([control plane in a container](guides/control-plane-container.md#backups-and-monitoring)).
