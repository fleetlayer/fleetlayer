- **What changed.** A slow background checkpoint of the control plane's database is logged once ("checkpoint: slow"),
  with how many pages it copied, no longer a second time as a slow `PRAGMA wal_checkpoint` statement. Its connection is
  now opened beside the pool, with the pool's settings, so it never borrows a request's place, not even at start-up
  (sc-11912).
