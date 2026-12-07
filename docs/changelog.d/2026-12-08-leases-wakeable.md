- **A pool wakes past a member that waking can't bring back.** Only a pool's lowest member that's down was woken,
  so while a memory gate held the own build server down (for hours on a busy day), the paused box a tier above it
  never got its `lease.queue` and builds queued. A kind with `wakeable: false` is passed over while it's down: the
  next tier's member that's down is woken instead, and the passed-over kind gets no pool `lease.queue` of its own.
