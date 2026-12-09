# fleetlayer-capacity

How much room each machine has, so nothing runs out of memory, swaps itself solid, pegs its CPU until everything
freezes or fills a disk, and so idle machines can take more work. A node's `capacity:` limits read its figures to
refuse new sessions on a machine that's full ([Keep a machine out of swap](../guides/day-to-day.md#keep-a-machine-out-of-swap-a-cap-and-a-memory-floor)).

It's a node plugin that ships with Fleetlayer as `fleetlayer-capacity`. Every 15 seconds it looks at the machine it
runs on:

- **CPU:** how busy it was since the last look, iowait and the load average, and the CPU limit when the node runs in a
  container.
- **Memory and swap:** total and available (inside a container, its own limit, not the host's), swap used.
- **Pressure:** on Linux, pressure stall information (PSI): the share of the last 10 and 60 seconds in which tasks
  waited for a CPU, for memory or for the disk. It's the figure that matters: memory 90% used with no pressure is page
  cache doing its job; 70% used while tasks wait on memory is a machine about to freeze. On macOS, the system's memory
  pressure level (normal, warn or critical), the one Activity Monitor graphs.
- **Disks:** each local file system, the fullest first, without the ones in memory, inside containers or read-only
  (a mounted disk image, an ISO, a snap: always full, never filling). ZFS datasets that share their pool's room count
  once, and a Proxmox host skips its containers' disks (each container's own node reports them).
- **Power:** on a laptop, whether it runs on battery.
- **What runs inside it (Linux):** each Proxmox VM and LXC container, Docker container, the Kubernetes or k3s pods,
  each Unix user's slice and the system's services, from the cgroup tree: their CPU share, memory in use against their
  own limit (without the file cache the kernel can drop, which otherwise keeps any container that reads files near its
  limit), swap and memory pressure. Docker containers (systemd driver) also count in the system services' total.

Inside a container (an LXC, Docker), the container is the machine: its own memory limit, CPU time and pressure, not
the host's.

It decides one **state** for the machine and for each thing inside it, with the reasons in words:

| State | When (defaults) |
|---|---|
| `critical` | everything stalled on memory 10% of the last 10 s, memory available under 5%, on Linux swap over 80% used while memory is under pressure, a disk under 3% free (or under 2 GB and 10%), or macOS memory pressure critical |
| `strained` | tasks waited on memory 10% of the last 10 s, memory available under 12%, a disk under 8% free (or under 10 GB and 15%), tasks waited for a CPU 60% of the last 10 s, or on macOS swap over 1× RAM |
| `busy` | CPU over 80% busy, tasks waited for a CPU 25% of the last 10 s (or, without PSI, a load over 1.5 per CPU), tasks waited on the disk 30% of the last 10 s, on macOS memory pressure warn (everyday use on a Mac), or on macOS swap over half of RAM |
| `ok` | none of these |

Swap is judged differently on a Mac. macOS creates swap files as it needs them and deletes them when it's done, so its
swap total grows and shrinks with what's in use and swap stays nearly 100% used whenever there's any. Against physical
memory it means something: over half of RAM in swap makes a Mac `busy`, more than all of it `strained` (`swap is 1.2×
RAM`). How short memory really is comes from the kernel's own pressure level, the one Activity Monitor graphs: warn,
which is ordinary on a Mac in daily use, makes it `busy`, critical `critical`. The thresholds are `mac_swap_ram_busy` and `mac_swap_ram_strained`, in
percent of RAM. Swap counts only while the Mac is swapping out (at least 1 MB a second over the last minute,
`mac_swap_out_rate` in bytes): macOS frees swap only as its pages are touched again, so what's left from earlier says
nothing about now.

The swap-out rate is in the reading as `swapOutRate`, bytes a second over about the last minute (`pswpout` in
`/proc/vmstat` on Linux, `Swapouts` from `vm_stat` on macOS), once the plugin has run a few looks.

It also keeps an hourly history in its state directory (30 days, a few hundred KB) and forecasts from the last week:
the days until each disk fills at that rate (within 60 days), and the week's peak memory use. The fit starts again
after a big jump in free space (a clean-up), so last week's full build directory doesn't count once it's gone. A
disk that will fill within three days makes the machine `strained`, within a day `critical`, but only from two days
of history that a straight line fits well: one big build on a fresh install never stops a machine taking work.

Something inside the machine is `critical` at 95% of its memory limit and `strained` at 88%, or when its own tasks
wait on memory.

It publishes all of it as one `capacity.host` reading keyed by the machine's name (the node's machine name; on a Mac
whose node.yaml doesn't name its machine, its LocalHostName from Sharing settings, since the hostname DHCP hands it can
change from one network to the next; `machine:` in the plugin's config sets it outright): at once when the state changes,
otherwise once a minute. The dashboard's **Capacity** tab (under Fleet) shows them beside the Claude accounts' use and the lease
queues. Nothing in it stops or kills anything: it only measures.

## Setup

On **one node per machine** (the machine's main Unix user: other nodes on the same machine would publish the same
figures), in `node.yaml`:

```yaml
plugins:
  - name: capacity
    command: fleetlayer-capacity
    grants: [reading.publish]
    config:                     # all optional
      interval: 15              # seconds between looks (at least 5)
      publish_every: 60         # seconds between readings when the state doesn't change
      boundaries: true          # the VMs, containers and slices inside the machine
      state_dir: ~/.local/state/fleetlayer/capacity   # the hourly history forecasts come from
      thresholds:               # any of these, in percent
        memory_available_critical: 5
        memory_available_strained: 12
        memory_full_critical: 10
        memory_some_strained: 10
        swap_critical: 80             # Linux: % of the swap total, while memory is under pressure
        mac_swap_ram_busy: 50         # macOS: swap used as % of RAM
        mac_swap_ram_strained: 100
        mac_swap_out_rate: 1048576    # macOS: swap counts only while swapping out this many bytes a second
        cpu_some_strained: 60
        cpu_some_busy: 25
        cpu_busy: 80
        io_some_busy: 30
        disk_free_critical: 3
        disk_free_strained: 8
```

It needs no privileges and no privacy permission. On Linux it reads `/proc` and `/sys/fs/cgroup`, which any user may
read, and names Proxmox VMs and containers from `/etc/pve` when it's readable (otherwise they show by number). On
macOS it runs `sysctl`, `vm_stat`, `iostat`, `pmset` and `df`.

To look at a machine by hand, without a node:

```
$ fleetlayer-capacity sample
state: strained
  tasks waited on memory 14% of the last 10 s
cpu: 16 CPUs, 72% busy, load 13.20
memory: 5.0 GB of 64.0 GB free (host), swap 3.0 GB of 8.0 GB used
...
```

`--json` prints the reading's data.

## Watches: an event when a figure stays past a threshold

A watch tells the session that owns a machine when one of its figures has been too high or too low for long enough,
including "too low for too long": a rented build box idle for an hour, a disk filling, memory short all afternoon. It
publishes one `capacity.watch` event when it trips and one when it clears, never more in between, so a session can
act on it (pause the box, clean the disk) without polling or an alert rule of its own:

```yaml
plugins:
  - name: capacity
    command: fleetlayer-capacity
    grants: [reading.publish, event.publish, reading.subscribe]   # reading.subscribe only for unless_lease
    config:
      watches:
        - name: idle
          metric: cpu
          below: 5              # or above:
          for: 1h               # past it on every look for this long: tripped
          clear_after: 2m       # back on the other side this long: cleared (default 2m)
          unless_lease: { kind: build-1, node: agents }   # optional: never while a lease of this kind is in use
        - name: data-filling
          metric: disk_free
          mount: /data          # default: the fullest file system
          below: 10
          for: 30m
```

- **Metrics** (percent unless said): `cpu` (busy), `load` (the one-minute load per CPU), `memory_available`,
  `swap_used`, `swap_used_gb` (GB in swap; a Mac's swap total follows what's in use, so not a percentage there),
  `swap_out_mb_s` (MB swapped out a second over the last minute: swapping now, where swap in use lags behind),
  `cpu_pressure`, `memory_pressure` and `io_pressure` (pressure stall, some, the 60-second figure;
  Linux), `disk_free`, and `state` (`above: busy` trips while the machine is strained or critical). A figure the
  machine doesn't report (pressure on a Mac, a mount that's gone) changes nothing.
- **`for` and `clear_after`** take minutes, hours or days (`30m`, `1h`, `1d`). A watch trips once its figure has been
  past the threshold on every look for `for`; one look on the other side starts that time again.
- **`unless_lease`** keeps a watch from tripping while a lease of that kind is held, waited for or asked for, by the
  [leases authority](leases.md)'s `lease.kind` reading. It's trusted only from the node named (the authority's
  node), and a reading that's missing or more than two minutes old (`fresh:`) counts as in use: an idle watch errs
  towards "busy", since pausing a box someone's about to build on is the costly mistake. A lease starting clears a
  tripped watch.
- **The event:** `capacity.watch` on the `capacity` channel (`channel:` for another), subject `<machine>/<watch>`,
  body `{watch, machine, node, metric, op, threshold, state: tripped|cleared, value, since, unlessLease, note}`. The node
  needs `event.publish` in the plugin's grants, and the policy must let `plugin:capacity@<node>` `publish` on the
  channel. A session hears it by subscribing (`fleetlayer subscribe capacity --subject build-1/idle --start`) or as
  the channel's fallback session ([Events](../events.md#capacity-signals-capacity)).
- **`note`** (one line, at most 500 characters) is added to a trip's summary and the event's body (`note`): what to
  do about it, for whoever reads the alert.
- **A swap alert** for a machine that runs agent sessions: `metric: swap_out_mb_s`, `above: 20`, `for: 10m`, `channel:
  alerts`, with a `note` on closing finished sessions. Pair it with the node's `capacity:` limits, which refuse new
  sessions on a full node ([Keep a machine out of swap](../guides/day-to-day.md#keep-a-machine-out-of-swap-a-cap-and-a-memory-floor)).
- **Restarts:** what has tripped, and any event the node hasn't taken yet, is kept in `watches.json` in `state_dir`,
  so a restart neither trips a watch again nor loses an event (the next look sends it). How long a figure has been
  past its threshold starts again after a restart: an idle watch trips an hour after the plugin is back, not sooner.
- The reading lists each watch's state (`watches: [{name, state: tripped|clear, since, value}]`).

## What a reading holds

`capacity.host`, keyed by the machine's name. Bytes are integers, percentages are numbers from 0 to 100:

```json
{
  "os": "linux", "cpus": 4, "cpuQuota": null, "cpuPct": 37.5, "iowaitPct": 1.2, "load1": 1.9,
  "memTotal": 8589934592, "memAvailable": 2147483648, "memLimitedBy": "host",
  "swapTotal": 2147483648, "swapUsed": 104857600, "swapOutRate": 0,
  "pressure": {"cpu": {"some10": 4.1, "some60": 3.2},
               "memory": {"some10": 0.0, "some60": 0.1, "full10": 0.0, "full60": 0.0},
               "io": {"some10": 0.5, "some60": 0.4, "full10": 0.2, "full60": 0.1}},
  "macPressure": null,
  "disks": [{"mount": "/", "device": "/dev/sda1", "total": 107374182400, "avail": 32212254720}],
  "power": {"onBattery": false, "batteryPct": null},
  "state": "ok", "reasons": [],
  "boundaries": [{"kind": "lxc", "id": "117", "name": "search", "cpuPct": 2.1, "memBytes": 2147483648,
                  "memMaxBytes": 8589934592, "memoryPressure": 0.0, "state": "ok"}],
  "sampledEvery": 15, "publishEvery": 60,
  "forecast": {"disks": [{"mount": "/", "daysToFull": 6.4, "spanHours": 168, "fit": 0.93}], "weekPeakMemPct": 81.0,
               "weekPeakMemPressure": 3.0, "samples": 168}
}
```

A boundary's `memBytes` is memory in use, without inactive file cache. `memLimitedBy` is `cgroup` when the node runs in a container whose memory limit is below the host's. A boundary's
`kind` is `vm`, `lxc`, `container`, `pods`, `user`, `slice`, or `other` (past the 40 largest, the rest summed).
`cpuPct` of a boundary is its share of the whole machine. Read the newest with `fleetlayer readings capacity.host`.

`forecast` needs at least six hours of history before it names a disk, and lists only disks losing space; each
entry carries `spanHours` (the history it's fitted to) and `fit` (R², how well a line fits it).

## Moving it

Its state is the history and the watches' state in `state_dir`; `fleetlayer move` carries it. Without it, forecasts start again from
nothing, which costs a few hours of figures and nothing else.

## Monitoring

It reports its own status at least once a minute (`_fleetlayer.dev/plugin/status`). When six looks in a row fail, it
says it can't measure the machine and why; so it does when no look has finished for three intervals (a look stuck on
a file system, such as Proxmox's `/etc/pve`). Its status comes from a task of its own, so a stuck look can't silence
it. That shows on the node's status, the dashboard and wherever node problems alert. The Capacity tab marks a
machine's figures stale after three minutes without a reading (or twice `publish_every` and half a minute, when
that's longer), which catches a node that stopped publishing.

## Who sees it

A reading is visible where its node is: other nodes get it only if the access policy lets them read the machine's
node. Everyone signed in to the dashboard sees the Capacity tab, as they see the Machines tab. Besides numbers, a
reading names what runs on the machine (VM and container names, Unix user names) and its disks (mount points and
device names, which can hold a person's name, such as `/Volumes/Alex Backup`), nothing more.
