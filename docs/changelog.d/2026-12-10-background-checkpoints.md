- **What changed.** The control plane checkpoints its database in the background, every 5 seconds, on a connection of
  its own. Until now, SQLite's automatic checkpoint ran inside whichever commit filled the write-ahead log, and that
  commit waited for both files to sync: on a busy disk, a one-row insert behind a webhook delivery or a reading took
  up to 3 seconds. `/healthz` reports degraded when no checkpoint has finished for 5 minutes or the log has grown
  past about 200 MiB, and a checkpoint slower than a second is logged with its time.
