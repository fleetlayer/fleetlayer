## A build slot's lease runs out while the tests are still running

- **What it is:** a full test run under a lease outlived the lease kind's usual two-hour ttl. The lease ended, the
  slot was given to the next build in the queue, and two heavy jobs then shared one machine. Nothing failed loudly:
  the first run just got slower and the machine strained.
- **How it was solved:** `fleetlayer lease run` asks for the kind's `max_ttl` rather than its `ttl`, because its
  lease ends with the command anyway. It warns on stderr ten minutes before that limit, and again if the lease ends
  while the command still runs. `--ttl` still sets a shorter limit. (sc-13055)
- **Where it lives now:** plugins/leases/skill/SKILL.md and the leases docs. It belongs in the shared build machines
  guide: prefer `lease run` for one-shot work, and set a kind's `max_ttl` above your longest real job.
