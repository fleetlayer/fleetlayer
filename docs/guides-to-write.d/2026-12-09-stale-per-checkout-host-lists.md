## A build queues while a build machine sits idle

- **What it is:** a pool request for a build slot waits in line on full machines while another member of the pool has
  a free slot. The lease list shows no place in that member's line at all. The cause was outside the leases engine:
  every checkout had its own copy of the build-host list (`.dev-host`), made before the new machine joined the pool.
  The pool gave the build that machine's free slot, the build script found no host line for it, handed the slot back
  and asked again with the machine left out, and the second request queued everywhere else. On 8 Dec 2026, 220 of
  the 222 checkouts on one agents machine had a copy without the newest build box.
- **How it was solved:** the build script falls back to the shared per-machine list
  (`~/.config/fleetlayer/dev-hosts`) for a member the checkout's copy doesn't name, and says so. The project's
  instructions say to keep the list once per machine and not copy it into checkouts.
- **Footguns:**
  - A per-checkout override that's a copy of a shared file goes stale silently: prefer one shared file, and pin a
    single host with an environment variable when you need to.
  - When a script retries with something excluded, the request the person sees is the retry: look for the first
    attempt before blaming the scheduler.
- **Where it lives now:** `scripts/on-dev` (the fallback), AGENTS.md (the rule), `docs/plugins/leases.md`
  (`--exclude`). The guide: build servers and leases.
