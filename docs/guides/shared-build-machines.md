# Many agents, a few build machines

A dozen agent sessions each want to build and test a Rust workspace. Each build keeps eight cores busy and needs
several gigabytes to link. You have one or two build machines. Left alone, the sessions all build at once, the machine
runs out of memory, and everything on it stalls: the builds, the CI runner beside them, and any service that happens
to live there.

The author's fleet hit each of these:

- Several release builds with link-time optimisation linked at the same moment, next to a CI VM. The host ran out of
  memory and every service on it stalled for ten minutes. A person's sign-in failed because the sign-in service was
  one of them.
- Too many agent sessions on one small VM ate its memory before any of them started a build.
- One build slot for everyone turned into a long queue.
- A session took a slot by hand, then ran a script that takes its own slot. It waited on itself forever.
- Killed builds and killed waits left places in the queue behind. Later one of them held the only slot, idle, for 30
  minutes.
- A merge left conflict markers in the build script, and every build failed until someone looked.

This guide sets up build machines so none of that happens: slots that are leases, a memory scope around every build,
builds made cheaper so more fit, a cap on sessions, and checks that tell an agent when something goes wrong. The
examples are Rust and cargo; the same shape works for any heavy toolchain. It assumes builds already go to a build
server over SSH, as in [Notes for agents that build software](agents-building-software.md).

## 1. The model: slots, classes and memory scopes

A build host has a few **slots**. A build runs only while it holds one. There are two classes:

| Class | Commands | Why |
|---|---|---|
| Heavy | `cargo build`, `cargo test` | They link. Linking is where memory peaks, often several GB per binary. |
| Light | `cargo fmt`, `cargo check`, `cargo clippy` | No linking. Less memory, so more of them run at once. |

Each build also runs inside a **memory scope**, with its CPUs pinned and its job count set:

```sh
systemd-run --scope -q -p MemoryMax=12G -p MemorySwapMax=0 \
  nice -n 10 taskset -c 0-7 cargo build -j 8
```

- `MemoryMax` is a hard limit for everything in the scope. A runaway build is killed inside its scope, by the kernel,
  before the host itself runs short. The agent sees a failed build, not a frozen machine.
- `MemorySwapMax=0` stops the scope from swapping its way past the limit. A build that swaps is slower than one that
  fails and gets retried, and it drags the whole host down with it.
- **Say when the limit was the cause.** Once the kernel kills one process in the scope, systemd stops the whole scope,
  so cargo dies without printing an error and the build just fails. Name the scope (`--unit=<name>`) and, after a
  failure, read `systemctl show <name>.scope -p Result`: `oom-kill` means the limit killed it, so tell the agent that
  instead of leaving it to hunt for a bug that isn't there. Then `systemctl reset-failed <name>.scope`.
  `scripts/on-dev` does this.
- `taskset` keeps builds on some cores and leaves the rest for other work (a CI runner, the host's services).
- `-j` matches the CPUs and the memory: fewer jobs, fewer rustc processes holding memory at the same time.

Example numbers, from Fleetlayer's own [`scripts/on-dev`](../../scripts/on-dev):

| Class | Memory scope | Jobs | CPUs |
|---|---|---|---|
| Heavy | 12 GB | `-j 8` | 0-7 |
| Light | 6 GB | `-j 4` | 0-7 |

Then add up the worst case. Every slot full at its limit, plus whatever else the host runs, must fit in the host's
memory with room to spare. On a 64 GB host with a CI VM beside the builds:

| | Memory |
|---|---|
| CI VM, capped | 16 GB |
| 2 heavy slots × 12 GB | 24 GB |
| 2 light slots × 6 GB | 12 GB |
| The host itself, page cache, a compile cache server | 12 GB |

**Cap anything else that builds on the host too.** A CI VM gets a fixed memory size in the hypervisor, not a balloon
that grows. Containers get `--memory` with `--memory-swap` set to the same value. Release builds in a container get the
same treatment (section 3). The first incident above came from builds that had no limit at all, sharing a host with a
VM that also had none.

**Check:** on the build host, `systemd-run --scope -q -p MemoryMax=1G -p MemorySwapMax=0 true && echo ok` prints `ok`
as the build user. If it asks for authentication, either let that user start scopes with a polkit rule, or use
`systemd-run --user --scope` with a lingering user session (`loginctl enable-linger <user>`). Recent systemd delegates
the memory controller to user sessions, so `MemoryMax` works there too.

## 2. Slots as leases

A slot is a lease from Fleetlayer's [leases plugin](../plugins/leases.md). One authority on an always-on machine keeps
every lease for the fleet. Agents on every machine take a lease before a build and wait their turn when every slot is
taken.

One kind per class, in the authority's leases settings:

```yaml
kinds:
  build-server:
    description: Heavy builds and test runs (they link)
    slots: 2
    ttl: 2h
    stuck_after: 45m          # someone waiting this long is a problem
    alert: { wait: 10m, count: 3, within: 1h }   # tell the capacity channel when builds really wait
  build-server-light:
    description: fmt, check and clippy (no linking)
    slots: 2
    ttl: 1h
    idle: 10m                 # a session that stopped using its slot gives it back soon
    stuck_after: 30m
```

Check an edit with `fleetlayer-leases check` before saving it; the plugin reads the file again within 15 seconds.

What a lease gives you that a lock file doesn't:

- **A queue.** `acquire --wait` waits in line, first come first served, and says where it is.
- **A reason.** Every lease says what it's for, so `fleetlayer lease list` shows who holds each slot and why.
- **It ends with its holder.** A lease tied to a process (`--pid`, or the process that ran the helper) ends within
  seconds of that process exiting, however it exits. A killed build frees its slot. A killed wait leaves the queue.
- **A time limit.** Every lease ends at its TTL even if nothing else ends it.

```sh
fleetlayer lease run build-server --reason "test fleetlayer-node (my-branch)" -- cargo test -j 8 -p fleetlayer-node
```

`lease run` holds the slot only while the command runs and releases it however the command ends. Without `--ttl`, its
limit is the kind's `max_ttl`, so a long test run keeps its machine. Most waits for a
shared build machine aren't missing room but slots held and unused after a build finished (a forgotten `release`):
`lease run` leaves nothing to forget, and the `lease.kind` reading counts held-but-idle time apart from real waits,
so you add a machine only when builds really wait (a kind's `alert` says when).

### Let the scripts take the slot

Agents shouldn't take slots by hand around a build. The build scripts take their own:

- [`scripts/on-dev`](../../scripts/on-dev) takes a light slot for `fmt`, `check` and `clippy` and a heavy one for
  `build` and `test`, tied to its own process. It releases the slot when it returns, and a killed `on-dev` releases it
  within seconds.
- [`scripts/build-images`](../../scripts/build-images) holds its slot with a waiter (`fleetlayer-dev-slot run`): the
  waiter starts the build on the host and ends as soon as the build writes its status file, success or failure (or
  after two hours), which releases the slot; a waiter that dies releases it within seconds. Every check it makes over
  SSH has its own timeouts, so a dead connection can't hold the slot. A failed build says why: the compiler's error
  lines, or the signal that stopped it (`<commit>.why` on the host). All its Rust builds run in one container with a
  memory cap, never inside BuildKit, which has none. Each build unpacks its commit into a source folder of its own
  (`src-<commit>-<n>`, removed when it ends) and shares one cargo target folder, so two builds at once (a deployer's
  and a release) never build each other's source, and cargo's lock on the target makes them take turns.

Both call one **slot helper**, so the leases plugin's details live in one place.
[`scripts/fleetlayer-dev-slot`](../../scripts/fleetlayer-dev-slot) is that helper: `acquire <reason>` prints a lease
ID once a slot is free, `release <id>` gives it back, and the class picks the kind (`build-server` or
`build-server-light`). Put it on PATH once per machine and every checkout finds it:

```sh
ln -s "$PWD/scripts/fleetlayer-dev-slot" ~/.local/bin/
```

Your own projects' scripts can call the same helper. Write the rule into the agents' instructions (`AGENTS.md`): run
builds through the scripts, never take a slot by hand and then run a script, and never run cargo on the build host
outside them.

**Check:** `fleetlayer lease list` shows both kinds with their slot counts. Run `scripts/on-dev check` and, while it
runs, `fleetlayer lease list` in another shell shows a `build-server-light` lease with the reason
"fleetlayer on-dev check (<checkout>)". Press Ctrl-C on the build, and within a few seconds the lease is gone.

## 3. Make each build cheaper

Every gigabyte a build doesn't need is room for another slot.

**Debug info.** Full debug info makes the linker read and write gigabytes per test binary. Line tables are enough for
backtraces with file and line numbers, and your dependencies rarely need any:

```toml
[profile.dev]
debug = "line-tables-only"

[profile.dev.package."*"]
debug = false
```

`cargo test` uses the dev profile, so test builds get it too. In Fleetlayer's workspace this made debug and test
builds link in a fraction of the memory, which is what let the light and heavy classes have separate, smaller limits.
Use full debug info locally when you need a debugger.

**A shared compile cache.** Twelve worktrees of the same repo compile the same dependencies twelve times.
[kache](https://github.com/kunobi-ninja/kache) (Apache-2.0) runs as Cargo's `rustc-wrapper` and restores cached
compiler outputs into each worktree's own `target/`, as copy-on-write clones where the file system supports them
(APFS, Btrfs, XFS, ZFS with block cloning). Every worktree keeps its own build directory and lock, so parallel builds
never queue on one shared `target/`, and a second worktree of the same revision builds in seconds while adding little
disk. kache manages its cache within a size budget. Watch for flags that write source paths into the output (such as
`-C instrument-coverage` on every crate): they make units depend on the checkout's path, and then nothing is shared.

```sh
export RUSTC_WRAPPER=kache
```

Where kache isn't available, [sccache](https://github.com/mozilla/sccache) is the fallback. Give each project its own
cache directory and server port, so it never mixes with other projects' builds on the same host:

```sh
export RUSTC_WRAPPER=sccache
export SCCACHE_DIR=/opt/code/myproject/sccache
export SCCACHE_CACHE_SIZE=20G
export SCCACHE_SERVER_PORT=4227      # a port per project
```

`scripts/on-dev` uses kache when the host has it, sccache otherwise, and neither when the host has neither, so it
always builds.

**Release builds.** Link-time optimisation needs the most memory of any build, all at the end. Run release builds
with fewer jobs (`-j 4`), in a container with a hard limit (`docker run --memory 12g --memory-swap 12g`), and holding a
heavy slot like any other build. That turns "several release builds link at once" from a host outage into a queue.

**Check:** on the build host, a second worktree of the same revision builds in a fraction of the first one's time,
and kache's (or sccache's) statistics show hits climbing. `cargo build` in a fresh worktree should take a fraction of the first one's time.

## 4. Cap the sessions on each machine

Builds are only half of it. Agent sessions use memory when they do nothing: the harness itself, its MCP servers,
language servers and file watchers each stay resident. Often that's several hundred megabytes per idle session. A
dozen idle sessions on an 8 GB VM leave nothing for the ones that work.

- **Pick a number per project and machine.** For example, at most six sessions of one project on a small VM. Put it in
  the project's `AGENTS.md`, so a coordinator agent knows the limit before it starts a seventh.
- **Close finished sessions.** A coordinator looks over the project's sessions every so often and closes the ones
  whose work is done. A closed session comes back with `fleetlayer session resume <session-id>`, under its old tab
  name, so closing loses nothing. A session whose last message still waits on you isn't closed (`fleetlayer session
  close` refuses it until you've answered, or with `--force`).
- **Alert when the count stays high.** A count above the limit for an hour usually means a coordinator stopped closing
  sessions. Give it a check like any other background thing (see [Monitoring](monitoring.md)), sent to the coordinator.

`fleetlayer sessions --json` lists the node's running sessions, so a scheduled check is one line:

```sh
n=$(fleetlayer sessions --json | jq length); [ "$n" -le 8 ] || echo "$n sessions on $(hostname)"
```

**Check:** `fleetlayer sessions` on each agent machine lists no more sessions than your limit, and `free -h` shows
memory available after the idle ones.

## 5. A second build host

When the heavy queue is long most of the day, the next step is another build host, not more slots on the first. More
slots on one host means less memory per build or a host that runs out.

The shape: one pair of kinds per host (`build-a`, `build-a-light`, `build-b`, `build-b-light`), each sized for that
host's memory. `~/.config/fleetlayer/dev-hosts` lists the hosts for every checkout on the machine, one per line,
each with its slot name and the memory for heavy and light commands (a checkout's own `.dev-host`, or
`$FLEETLAYER_DEV_HOST`, takes its place for that checkout):

```text
build-a  build-a  12G 6G
build-b  build-b  -   4G
```

A `-` for heavy memory makes a host take light commands only. Use it for a small host that shares a machine with
something more important (a CI runner, say): one heavy build there can starve its neighbour, while fmt, check and
clippy fit.

Two optional words can follow the memory. `slice=<unit>` runs each build's scope inside that systemd slice, so a cap
on the slice (`MemoryMax` on `builds.slice`, say) holds for every build on the host together and keeps room for sshd.
`cpus=<list|all>` sets the cores a build is pinned to: `0-7` by default, `all` for none. A host that takes two builds
at once wants `cpus=all`, or both share the same eight cores while the rest sit idle:

```text
build-c  build-c  24G 12G slice=builds.slice cpus=all
```

A Mac can take builds too, with `os=macos` on its line:

```text
laptop  laptop-build  12G 6G os=macos
```

A Mac has no systemd or cgroups, so its builds run under `nice` with no memory cap and no pinning: the lease's own
admission is the guard (give the kinds a capacity check that admits builds only on power and with memory to spare). The
checkout's copy goes under `~/.local/state/fleetlayer-builds`, so the SSH key's account needs nothing outside it, and
`slice=` is refused there. The commands that run in Docker on Linux (`swift-test`, `android-*`, `kmp`) don't run on a
Mac: given one, a pool asks again without it, and a single Mac host refuses them and says to pick a Linux host. Watch
the Mac's disk, since a `target/` grows to tens of GB.

`scripts/on-dev` gives each checkout one host, picked from the checkout's name, and keeps it: that host already has the
checkout's copy and its warm `target/`, so moving between hosts for each command would cost a cold build every time.
With a dozen worktrees, the names spread them over the hosts. It then takes that host's slot (heavy or light) and runs
inside that host's memory limits. `scripts/build-images` uses the first host.

With a line `pool <name>` in the list (or `$FLEETLAYER_DEV_POOL`), `on-dev` takes its slot from that
[lease pool](../plugins/leases.md#pools-own-machines-first-rented-boxes-as-overflow) instead and builds on the host
whose slot the pool gave: your own machines first, and a paused box woken only when they're full or refuse for room.
Mark that box's kind with `up_when_node_back` so it counts as up again however it was resumed.

Keep the list in the one shared file. With a copy in each worktree, a new pool member reaches only the copies someone
remembers to edit, and the pool hands it out to the rest anyway: they ask again without it (exit 75), so nothing fails,
but the new box sits idle for most checkouts.

**Check:** `fleetlayer lease list` shows one pair of kinds per host, and each host's builds hold only that host's kind
(the reason names the checkout).

## 6. Watch it

An agent should hear about each of these before a person notices builds are slow:

- **Memory pressure on the build host.** The kernel reports how long tasks stalled waiting for memory in
  `/proc/pressure/memory`. Alert when `some avg60` stays above a few percent for minutes, or on any `full` stall.
  Prometheus's node exporter has the same as `node_pressure_memory_stalled_seconds_total`. This catches the outage
  before it's an outage, which "is the host up" doesn't.
- **A queue that doesn't move.** The leases plugin reports a problem when a kind's first in line has waited past
  `stuck_after`. The problem turns its node's health red, so the node's heartbeat carries it to your monitor.
- **A lease that outlived its TTL.** A lease that ran into its TTL means a holder forgot to release it or was stuck.
  That's the holder's to fix, not the machine's owner's, so it doesn't turn the node red: the holder gets a message,
  and a `lease.expired` event goes to the `capacity` channel for whoever watches how the machine is used.
- **The session count**, from section 4.

The leases plugin's numbers are readings, readable anywhere in the fleet:

```sh
fleetlayer readings lease.kind      # held, waiting, oldest held and oldest waiting, per kind
```

Send each alert to the session that owns the build hosts, with instructions to look before asking: which lease is
stuck, whose session holds it, whether its process still exists.

**Check:** `cat /proc/pressure/memory` on the build host shows `some avg60` near zero when nothing builds.
`fleetlayer readings lease.kind` shows both kinds. `fleetlayer status` on the authority's node says `healthy`.

## Footguns

- **Unlimited builds next to an unlimited VM.** Several release builds linked at once next to a CI VM, the host ran
  out of memory and every service on it stalled for ten minutes. Fix: a memory scope around every build, a fixed
  memory size for the VM, release builds in a capped container, and every build behind a slot (sections 1 and 3).
- **Too many sessions on one VM.** Idle sessions ate the memory before any build ran. Fix: a session limit per project
  and machine, a coordinator that closes finished sessions, and an alert on the count (section 4).
- **One slot for everyone.** A single slot turned into a long queue, and quick checks waited behind full test runs.
  Fix: light slots for commands that don't link, cheaper builds so more slots fit, then a second host (sections 2, 3
  and 5).
- **A slot taken twice.** A session took a slot by hand, then ran a script that takes its own. The script waited for
  the slot its own session held, forever. Slots don't nest. Fix: scripts take their own slot, and agents never take
  one around a script. If you need a slot for a one-off command, take it and run cargo directly, not the script.
- **Places in line that outlive their builds.** Killed builds and killed waits left leases queued. One later reached
  the front and held the only slot, idle, for 30 minutes. Fix: tie every lease to the process doing the work (the
  helper does, through `FLEETLAYER_LEASE_PID`), so a killed process leaves the queue within seconds; keep TTLs short
  for the class (an hour for light commands); and set `stuck_after` so a queue that stops moving is an alert. On the
  authority's machine, `fleetlayer-leases release <id>` ends a stray lease by hand, and **Release** on the dashboard's
  Leases page (Fleet > Capacity, **All leases** beside "Waiting for room") does the same from anywhere for the holder's owner or an admin.
- **Conflict markers in the build script.** A merge left them in, and the script failed for everyone until someone
  read it. Fix: a CI step and a pre-commit hook that fail on them, and `bash -n` over every script:

  ```sh
  ! git grep -nE '^(<<<<<<<|=======|>>>>>>>)( |$)' -- scripts/ && for f in scripts/*; do bash -n "$f"; done
  ```

- **A build that swaps.** Without `MemorySwapMax=0`, a scope at its limit pushes into swap and the whole host slows
  down instead of one build failing. Set it on every scope.
- **One cache for every project.** A compile cache shared between projects on a host mixes their entries and lets
  one evict the other. Fix: a directory and server port per project (section 3).

**Check:** run the conflict-marker line above in each repo that has build scripts; it prints nothing and exits 0.
