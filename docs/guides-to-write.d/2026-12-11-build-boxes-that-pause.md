## Builds fail with "Connection timed out" when a build box is paused: list several, pick through a pool

**What it is:** with more than one build server in the list `scripts/on-dev` reads (`.dev-host`, the machine's shared
`dev-hosts`, or `$FLEETLAYER_DEV_HOST`), each checkout always builds on the same one, picked from its name, so its
`target/` stays warm there. A box rented as overflow is paused when it sits idle. A list written by hand without a
`pool <name>` line keeps picking the paused box for some checkouts, and every build, test or lint run there fails at
once with ssh's `connect to host … port 22: Connection timed out` (exit 255), while other checkouts work.

**How it was solved:** with a `pool` line, the build slot comes from the lease pool, which knows which members are
paused or down and gives one that answers (own machines first, a rented box only as overflow). Without one, on-dev
now warns ("picking a host without the lease pool: paused boxes won't be skipped"), checks that the picked host
answers over SSH, passes over one that doesn't for the next in the list, and fails only when none answers, naming
each host it tried and ssh's error for each. `clean` and `android-fetch` stay on the picked host: they act on the copy
already there. The fix is still to add the `pool` line.

**Where it lives now:** `scripts/on-dev` (its header and the host pick), tested by `scripts/on-dev-test` (run by
`scripts/lint shell`); the pool in `docs/plugins/leases.md`. It belongs in the guide to running builds on a shared
build server, beside setting up the pool.
