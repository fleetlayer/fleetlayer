## A gated own server keeps the overflow boxes asleep

- **What it is:** a build pool wakes its paused boxes one tier at a time, the lowest member that's down first. When
  something other than the queue takes the cheapest machine out (a memory gate that marks the home build server down
  while its host runs short, often for hours), that member stays "the lowest one down", so nothing above it is ever
  woken and builds wait for hours beside a paused box.
- **How it was solved:** `wakeable: false` on the kind of a machine the queue can't start. The pool passes over it
  while it's down and wakes the next tier. An explicit setting rather than guessing from the mark's reason ("paused…")
  or from whether anyone subscribes to the kind: reasons are free text, and the lease authority can't see subscribers.
- **Where it lives now:** `plugins/leases/src/engine.rs` (`wake_rule`), `docs/plugins/leases.md` (Pools), the leases
  skill. The guide: overflow build boxes that pause when idle, with a memory gate on the own server.
