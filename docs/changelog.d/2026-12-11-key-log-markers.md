- **The key log marks its own late leaves.** A leaf logged late (a head from before the log, backfilled) or again
  (from the log's first version) now has a marker leaf just before it, signed and witnessed like every leaf. The
  owner's key log monitor reads these from the log, so it no longer takes the control plane's word for what went in
  late. A log older than markers names its late leaves once, in one transition block at its next start. A monitor that
  first checks such a log takes that block only if its witnesses held those leaves before markers existed. Backfill
  now closes for good once the log takes its first record. The monitor also reports a disagreement between its markers
  and the control plane's audit log.
