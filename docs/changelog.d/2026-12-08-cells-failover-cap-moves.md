- **The hourly failover cap counts moves.** A cell failed over twice in an hour counted once, since each failover
  replaced its timestamp, so a node lost after another could move more cells than `failover.max_cells_per_hour`. The
  watcher now keeps the hour's failovers of each cell (`fleetlayer.dev/auto-failovers`) and counts every one.
