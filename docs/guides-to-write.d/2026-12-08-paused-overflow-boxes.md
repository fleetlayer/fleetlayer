## Paused overflow boxes that never wake, or wake too late

- **What it is:** two traps when build boxes are paused when idle and woken by a lease queue. A box someone resumes by
  hand, without telling the lease authority, stays "down" there and sits idle while builds queue for it. And a cheaper
  machine that's up but refusing every build for room (a laptop that's strained) counted as "full", so the next box
  waited the whole overflow time though no slot was about to free.
- **How it was solved:** a kind can name the box's node in `up_when_node_back`: once that node has been offline since
  the kind was marked down, its coming online again marks the kind up. A pool whose members that are up all refuse for
  room wakes its next box after a minute instead of `overflow_after`; members full of holders keep the overflow wait,
  and tiers still wake one at a time.
- **Where it lives now:** `plugins/leases/src/engine.rs` (`wake_rule`, `nodes_back`), `docs/plugins/leases.md`
  (Pools, Down), the leases skill. The guide: overflow build boxes that pause when idle.
