# Machines

The machines plugin rents servers for your agents when they need them and turns each into a Fleetlayer node. An agent
asks for a machine of a profile you wrote (`fleetlayer machines create build --reason "full test run"`), and a few
minutes later it has a box of its own: a node linked to your control plane, owned by the profile's team and shared with
the agent that asked. When the work is done the machine pauses: it's snapshotted and its server is deleted, so a paused
machine costs only its snapshot. Resuming it brings the same node back, with its files where they were.

Hetzner Cloud is the first provider, on your own account and token. A `local` provider (folders on the provisioner's
machine) is there for trying it out and for tests. Resuming on Hetzner hasn't been tried on a real server yet: run
`fleetlayer-machines smoke` (below) on your account before you rely on it.

It's for what one agent or a few need now: a bigger build box for an hour, a machine per batch of agents during the
day, a clean box for something you don't want on your own servers. It isn't a cluster manager: no autoscaling groups,
no load balancers, no containers.

## How it fits together

- **The provisioner** is a node on a Unix user of its own, with no agent sessions and no harness, running this plugin.
  It holds the provider's token, which is root on every server it makes, so nothing else may run beside it. The
  control plane refuses a provisioner whose node has ever had a session.
- **Agents ask through a tool** the provisioner's node shares (`machines`). Every call goes through your access policy
  and its audit log, and Fleetlayer's default rules ask you before each `create` and `resume` (they spend money).
- **The control plane makes the node.** The plugin cites the call you allowed to reserve the machine's node
  (`link/node_provision`), so a stolen provisioner token alone makes nothing. It owns the profile's names (`build-*`),
  so nothing else can take `build-3`. [Provisioners](../access-control.md#provisioners-nodes-made-for-machines) has
  the rules.
- **No Fleetlayer credential is in the user data.** The server boots with cloud-init that makes two users (`fl-admin`,
  the provisioner's SSH key and passwordless sudo, the only user SSH lets in; and the agents' user, with no sudo) and
  installs an SSH host key the provisioner made, so the first connection is checked; the box keeps that host key
  for good, snapshots included. Fleetlayer, the node's key, its `node.yaml` and its join token each arrive over their
  own SSH command. The join token is bound to the node's key, so a token read on the way is useless to anyone else.
  The host key's private part is in the user data, which any process on the box can read from the provider's
  metadata service: an agent there could pose as its own box to the provisioner, and nothing more.

## Set it up

1. **A Unix user for the provisioner** on an always-on machine (a home server, a small VPS), with a node of its own
   (`fleetlayer admin node add machines`, then [install the node](../guides/node-services.md)). No harness, no sessions.
2. **The provider's token.** In the Hetzner console, make a project for your agents' machines and an API token with
   read and write access. Put it in a file only this user can read:

   ```sh
   install -m 600 /dev/null ~/.config/fleetlayer/hetzner-token
   # paste the token as the file's only line (or HCLOUD_TOKEN=...)
   ```

   The plugin refuses a token file others can read, and never puts the token in readings, events or logs.
3. **A node template**: the `node.yaml` each machine gets, with `{name}` for its name. No secrets in it: the join token
   goes to the file `control.token_file` names, which must be under the box user's home.

   ```yaml
   # ~/.config/fleetlayer/build-node.yaml
   name: "{name}"
   control:
     url: wss://control.example.com/v1/link
     token_file: ~/.config/fleetlayer/node-token
   capacity:
     max_sessions: 6
     idle_after: 30m
   plugins:
     - name: claude-code
       command: fleetlayer-claude-code
   ```

4. **The settings**, `~/.config/fleetlayer/machines.yaml`:

   ```yaml
   accounts:
     hetzner: { provider: hetzner, token_file: ~/.config/fleetlayer/hetzner-token }
   profiles:
     build:
       description: A bigger box for builds and test runs
       account: hetzner
       type: cpx41                   # Hetzner's server type
       location: [fsn1, nbg1, hel1]  # tried in order when one has no room
       node: { name: "build-{n}", team: infra, template: ~/.config/fleetlayer/build-node.yaml }
       setup: [~/.config/fleetlayer/build-setup.sh]   # run as the agents' user once it's linked
       ready: [claude-code]          # plugins that must be running before it's ready
       max: 3                        # running or paused at once
       lifetime: 4h                  # pauses itself after this (an hour's warning first)
       idle: { pause_after: node.idle }  # and when its node has been idle (capacity.idle_after in the template)
       max_lifetime: 12h             # extend stops here
       paused: { destroy_after: 14d }
   limits:
     month: { limit: 100, currency: EUR, at_limit: pause }
     machines: 5
   ```

   `fleetlayer-machines check` reads it and names any mistake.

5. **The plugin and its tool** in the provisioner's `node.yaml`:

   ```yaml
   plugins:
     - name: machines
       command: fleetlayer-machines
       grants: [node.provision, node.drain, fleet.query, event.publish, event.subscribe, message.send, reading.publish, reading.subscribe]
   tools:
     - name: machines
       command: fleetlayer-machines
       args: [serve, --caller, "{caller}"]
       allow: ["*"]
       check_calls: true
       call_targets:
         create: ["/profile"]
         resume: ["/name"]
         pause: ["/name"]
         pause-force: ["/name"]
         extend: ["/name"]
         destroy: ["/name"]
         wake: ["/profile"]
   ```

6. **The policy**: name the provisioner and its profiles, with the same teams, and let the plugin drain its machines
   before it pauses them (where your policy doesn't allow everything already):

   ```yaml
   provisioners:
     - node: machines
       max: 5
       profiles:
         build: { names: build-*, team: infra }
   rules:
     - { who: "plugin:machines@machines", can: close, to: "machine:machines/*" }
   ```

Install Fleetlayer on the boxes either from the provisioner's own installation (`install: self`, the default, when the
box runs the same platform as the provisioner) or from a release tarball you name with its checksum (`install:
{tarball: ~/fleetlayer-linux-x86_64.tar.gz, sha256: …}`).

## When the box can't reach your control plane

A rented box links to the control plane at the address in its node template, so that address must be reachable from
the internet (a VPS, a home server behind a tunnel or with a public port). When it isn't (the control plane runs on
your laptop, or on a home network with no way in), the provisioner carries the box's link to it over SSH:

```yaml
profiles:
  build:
    reach: tunnel   # or auto (the default): a tunnel when the template's address is loopback, private or a LAN name
```

The provisioner keeps one SSH connection to each such box, with its own key and the box's pinned host key, forwarding
one port on the box's loopback to a small listener on the provisioner's. The box's node links to
`ws://127.0.0.1:47100/v1/link`, and the listener passes on only the link and the join to the control plane, so nothing
else of it (its API, webhooks, the dashboard) is reachable from the box, and it drops any forwarded-for headers a box
sends. The box's SSH server allows that one forward and no other. The connection is made again when it drops, and the
plugin's status shows a problem when a box's tunnel has been down for five minutes. The provisioner must be able to
reach the control plane itself, and the box is only useful while the provisioner's machine is awake, so tunnelled
profiles default to a 4-hour `lifetime` and an 8-hour `max_lifetime` (12 and 24 hours without a tunnel).

Choose `reach` before you create machines from a profile: a box made without a tunnel doesn't allow the forward, and a
tunnelled box's node keeps linking to its loopback.

## Machines as lease kinds

A rented build box can take builds through [leases](leases.md) like your own build server: each machine is a lease
kind, marked up when the machine is ready and down when it pauses, so no build is sent to a box that isn't there.

1. One kind per machine in the leases settings (on the leases authority's node), with `start_down` so a kind isn't
   offered before its first machine exists, and `idle_after` if machines should pause when nobody uses them:

   ```yaml
   kinds:
     rented-build-1: { slots: 1, start_down: "no machine yet", idle_after: 30m, alert_wait_after: 2m }
     rented-build-2: { slots: 1, start_down: "no machine yet", idle_after: 30m, alert_wait_after: 2m }
   ```

   Put them in a [pool](leases.md#pools-own-machines-first-rented-boxes-as-overflow) behind your own build server
   to have them used only as overflow.
2. The profile names them, one per machine in order (`build-1` takes the first), at least `max` of them:

   ```yaml
   profiles:
     build:
       # ...
       max: 2
       lease: { kinds: [rented-build-1, rented-build-2] }   # at: <node> when more than one shares a leases tool
       idle: { pause_after: lease.idle }   # pause when its kind has had no lease for idle_after
   ```
3. The provisioner's node may use the leases tool (its `allow:` on the authority's node), and the policy lets the
   plugin mark the kinds. Its calls come from the provisioner's node as a whole, which the person can't be asked
   about from another node, so it needs an allow rule:

   ```yaml
   rules:
     - { who: "-@machines", can: write, to: "service:leases/kind/rented-build-*" }
   ```

What it does:

- **Ready** (made or resumed): the kind is marked up, and builds that waited in its line start there.
- **Pause**: the kind is marked down first, so nothing new starts; a lease still held stops the pause (the kind is
  marked up again and the machine runs on, with the reason in `show`), because a machine is never paused under a
  lease. `pause-force` goes ahead regardless.
- **Destroy**: the kind is marked down.
- Lease events count only from the leases authority (the one `lease.at` names, or the one leases tool the
  provisioner may use), and `node.idle` only from the control plane: any node may publish on the `capacity` channel,
  a rented box included, so the plugin checks who published each one and drops the rest.
- With `idle: { pause_after: lease.idle }`, the kind's `lease.idle` (on its signals channel, `capacity` unless you
  changed it) makes the machine idle and its `lease.idle` clearing makes it busy again, with the same billed-hour
  timing as `node.idle`.

### Starting machines when builds wait

With `wake: { on: lease.queue }` a profile's machines are also started for builds that wait. This spends money by
itself, so it's off unless the profile asks:

```yaml
profiles:
  build:
    # ...
    lease: { kinds: [rented-build-1, rented-build-2] }
    wake: { on: lease.queue, after: 5m }   # someone has waited 5 minutes (the default; at least 1m)
```

- The kind's `lease.queue` (it needs `alert_wait_after` in the leases settings) says someone is waiting. Once the
  oldest request has waited `after`, the plugin resumes the kind's machine if it's paused, or makes it if there's
  none (`rented-build-2` is always `build-2`). A machine that's running, on its way or failed is left alone, and a
  kind past the profile's `max` never starts anything. One short wait that clears before `after` starts nothing. A
  machine whose pause was forced (its lifetime, the month's limit) isn't woken again for an hour, and one whose box
  blocked its own pause is never woken by itself: resume it by hand once you've looked.
- Every start goes through the plugin's own tool, as its node, so the control plane checks and audits it like anyone
  else's call: a new machine is the `wake` tool (`tool:machines/wake/<profile>@<provisioner>`), a paused one the
  `resume` tool on its name. `max`, `limits.machines` and the month's limit apply as to any create or resume.
  Fleetlayer's default rules ask the person for every `create`, `resume` and `wake`, so until you allow them a wake
  waits on an approval: unanswered within a minute, it counts as a failed start and is tried again after its
  back-off. To let waking spend without asking, allow the provisioner's own calls:

  ```yaml
  rules:
    - { who: "-@machines", can: call, to: "tool:machines/wake/build@machines" }
    - { who: "-@machines", can: call, to: "tool:machines/resume/build-*@machines" }
  ```

  and the tool's `call_targets` name the profile for `wake` (`wake: ["/profile"]`, beside `create`).
- Each start is announced as `machine.wake` on the `capacity` channel, with the kind, the machine, how long leases
  had waited and whether it worked. A start that fails is tried again after 10 minutes, then 20, 40 and so on (at
  most every 4 hours) while the queue stays tripped, and the plugin's status shows the error meanwhile.

## Use it

```sh
fleetlayer machines profiles                     # what you can rent, and what's in use
fleetlayer machines create build --reason "full test run for the billing change" --wait
fleetlayer machines list                         # every machine, its state, what it's cost
fleetlayer machines show build-1                 # one machine and its steps
fleetlayer machines extend build-1 --for 2h      # keep it longer (up to max_lifetime)
fleetlayer machines pause build-1 --wait         # drain it, snapshot it, delete its server
fleetlayer machines resume build-1 --reason "more tests" --wait
fleetlayer machines destroy build-1              # server, snapshot and node gone
```

Agents use the same calls as MCP tools on the `machines` tool. Once a machine is ready, start sessions on it like on
any node (`fleetlayer session start --on build-1 --tab tests --cwd ~/work …`).

## What happens

**Create** checks the profile's `max`, `limits.machines`, where the type can be ordered now, and whether the month
would stay under its limit if this machine ran out its whole lifetime. Then it reserves the node and works through its
steps: the server, its boot, SSH, Fleetlayer, the node's key, the join, the link, your setup scripts and the ready
checks. A step that fails in passing (a rate limit, the provider's hiccup) is tried again; one that fails for good
leaves the machine `failed`, with its steps in `show` and the caller told.

**A failed machine is put right without losing a disk that was in use.** An hour after it failed
(or at the end of its lifetime, if that's sooner), unless someone acted first, the round puts it right by what it was
doing: a pause is tried again from the step it failed at (its disk or its snapshot is still there), a resume goes back
to paused from its snapshot (the new server deleted, its node suspended again), a destroy is tried again, and only a
failed create (nothing on it yet) is destroyed. Each failure is an event and a message to whoever asked for the
machine, and the plugin's status shows a problem while a failed machine still holds a server two hours on. With
`at_limit: pause` this happens at once when the month's limit is reached. Destroying deletes every server and snapshot
carrying the machine's label, recorded or not, and a snapshot that failed is deleted rather than left billing.

A pause that keeps failing on the box bills until it succeeds, so a forced one (a lifetime or max_lifetime ending, the
month's limit, `pause-force`) whose steps on the box have failed twice goes on without them: its node is suspended (its
token stops working), the server powered off, snapshotted and deleted. Its keys and token weren't wiped first, so the
snapshot may hold them: `show` says so (`keysInSnapshot`). The box that blocked its pause is the one to distrust, so its
keys count as exposed: the provisioner keeps no copy, and the resume gives the node a new key and joins with it (which
resets its enrolment, as `keep_key: false` does). A pause nobody forced is only
tried again; its lifetime ends it. The keys are wiped as root, so nothing the agents' user does to its own files stops
that step.

**Pause** drains the machine first: each session on it is asked to push its work and move to a node with room, or
close, for up to the profile's `drain_timeout` (30 minutes by default). A session still there afterwards, or delivered
secrets left in files on the box (its snapshot would keep them), stops the pause and the machine runs on, with the
reason in `show` (`pause-force` goes ahead regardless; the policy asks for it unless you own the machine). Then it
stops the node, takes its keys and token off the box, trims the disk, suspends the node at the
control plane (its token stops working, its key stays), powers off, snapshots, and deletes the server.

**Resume** makes a server from that snapshot in the same location, puts the node's keys back (its classical,
post-quantum and sign keys: all three are taken off the box before its snapshot), gets a join token citing
the call you allowed, runs your setup scripts again, opens the node to sessions again (it was drained before its pause), and deletes the old
snapshot once the machine is ready.

**A fresh key at each resume.** With `pause: { keep_key: false }` in a profile (and after a pause that skipped the box,
below), the resume gives the node new keys (classical, post-quantum and sign), and the control plane pins the new ones at its
join. A new sign key is a new workload identity too: where a secrets source pins it (OpenBao through Fleetlayer's
sign-in), confirm the node's identity again after such a resume. With `keep_key: false`, the provisioner keeps no copy of the
node's keys while the machine is paused (they're wiped off the box before its snapshot and deleted on the
provisioner). The node keeps its name, team and sharing, but a join with a new key resets its enrolment, as any
does: what was bound to the old key (pins for secrets encrypted to it, a confirmation of its key) starts again. Use
it for boxes whose keys you don't want kept while they sleep.

**Lifetimes.** A machine pauses itself when its lifetime ends; whoever asked for it hears an hour before. If that
pause is refused (delivered secrets left in files on it), it's tried again each hour, and at its `max_lifetime` it's
paused regardless, leftover secrets and all. `extend` works only on a running machine, and its extra hours count
against the month's limit. A paused machine is destroyed after `paused.destroy_after`, if you set one.

**Idle machines.** With `idle: { pause_after: node.idle }` (or `lease.idle`, see [machines as lease
kinds](#machines-as-lease-kinds)), a machine whose node the control plane calls idle (nothing
on it has worked or waited on a person for the template's `capacity.idle_after`) is paused, drained first like any
pause. Hetzner bills each started hour, so the pause starts ten minutes before the server's next hour begins (at once
if it went idle inside those ten minutes): the hour is paid for anyway, and work that arrives meanwhile cancels it.
The plugin hears the `node.idle` events itself (the `event.subscribe` grant), takes the ones it missed when it starts,
and its status shows a problem when it can't hear them. A pause an idle machine refuses (a session that won't move,
secrets left in files) is tried again each hour while it stays idle; its lifetime still ends it. A machine whose node
can't say it's idle (it crashed, lost its network or its link) is paused the same way, every profile alike, once it
has been unlinked for 30 minutes.

**The month's limit** covers every account together. Both modes refuse new machines, resumes and extensions that
would pass it, counting machines still being made at their planned price; `at_limit: pause` also pauses
every running machine once the month's spend reaches it. Spend is worked out from the provider's prices (each started
hour, plus snapshots by the GB-month) and published as a `spend.month` reading, so the dashboard shows it beside your
other spending. Servers and snapshots with this fleet's label that no machine owns still bill, so they count too: a
server at its price until the month ends (and against `limits.machines`), a snapshot by its size.

## Watching it

- **Events** on the `machines` channel: `machine.created`, `machine.resumed`, `machine.failed`, `machine.destroyed`,
  `machine.orphaned` (its node hasn't been linked for 15 minutes; at 30 it counts as idle and is paused, before its next billed hour),
  `machine.limit`, `machine.recovered` (a failed machine tried again, paused back or destroyed), `machine.traffic` (80% of its included traffic), `machine.unknown` (a server labelled as this
  fleet's with no record here: left alone unless `unknown: delete`) and `machine.unknown_deleted`.
- **Readings**: `machine.status` per machine, `spend.month` per account. The [dashboard](../dashboard.md) reads
  `machine.status` to mark each rented machine with a purple pill and to show a paused one as paused, not offline.
- **The plugin's status** shows a problem once a running machine's node hasn't been linked for 15 minutes, when the provider has failed for 10 minutes, the token is refused, the
  settings don't load, no reconcile has completed in 15 minutes, sessions run on the provisioner's node, or servers or
  snapshots with the fleet's label that no machine owns are billing.
- **Reconcile** every five minutes compares its records with the provider by label: a server made just before a crash
  is adopted, one deleted outside Fleetlayer marks its machine `failed`, and snapshots, addresses, keys and firewalls no
  machine uses are listed. `fleetlayer-machines cleanup` removes those (snapshots only when you name them with
  `--snapshot <id>`). With `unknown: delete` at the top of `machines.yaml`, the reconcile itself deletes servers and
  snapshots with the fleet's label that no machine owns, once two reconciles in a row have found them, and says so
  (`machine.unknown_deleted`). Leave it off when anything else might share the fleet's label.
- **What the box says is outside data.** A failure's reason can quote the box's own output (a script's errors, the
  scan's findings), so the message to whoever asked for the machine is marked untrusted, and `show`'s problem and
  steps should be read the same way. The pause's scan runs from a root-owned copy of `fleetlayer` installed with the
  release, which the agents' user can't replace, though it still asks that user's node for what to look for: it's a
  safety net, not a guarantee.

Admin commands on the provisioner's machine: `fleetlayer-machines list|show|pause|destroy|reconcile|cleanup|status|check|smoke`.

**A smoke run** tries the provider for real, with no control plane or node: `fleetlayer-machines smoke --token-file
~/.config/fleetlayer/hetzner-token --sizes 5,20,60`. For each size it makes a server as a create does, fills that many
GB of its disk, snapshots it and deletes it, then makes it again from the snapshot as a resume does and checks over SSH,
with the host key pinned before the pause, that the box and its data came back. It prints how long each step took (a
guide for `drain_timeout` and lifetimes) and deletes everything it made, which costs a few cents. `--type` (default
`cx33`, which has room for 60 GB) and `--location` (default `fsn1`) pick the server.

## Moving the provisioner

Each provisioner on a provider account needs a fleet label of its own (`fleet:` in `machines.yaml`, or a different
node name): two that share one see each other's servers as unknown, and `cleanup` or `unknown: delete` on one would
delete the other's keys, firewalls, servers or snapshots.

Everything the plugin keeps is in its state directory (`~/.local/state/fleetlayer/machines` unless `state_dir` says
otherwise): the machines' records, their encrypted node keys and the key that encrypts them, its SSH key for the boxes
(`ssh-key`), and the label its servers and snapshots carry (`fleet`, the provisioner node's name when it first ran,
unless `fleet:` in `machines.yaml` names one). Its settings are `machines.yaml` and the provider's token file. To move
it to another machine, or another node name:

1. Let running machines finish or pause them (a pause or a create in the middle of its steps is picked up again after
   the move, but there's no need to test that).
2. Stop the provisioner's node, and copy the state directory, `machines.yaml` and the token file (mode 0600) to the
   new Unix user, keeping the paths `machines.yaml` names.
3. Start its node there with the plugin and tool as in [Set it up](#set-it-up), and change the policy's
   `provisioners` entry (and rules that name `-@<provisioner>` or `tool:machines/...@<provisioner>`) to the new node.
4. `fleetlayer-machines status` names the fleet's label: it's the old one, so the reconcile finds every server and
   snapshot it made. Then remove the old copy.

The node's keys stay encrypted to the provisioner's own key in the same directory, so paused machines resume as the same
nodes with nothing to re-approve.

## Security

- The provider's token is root on every machine: whoever reads it can rent servers on the account, read any machine's
  disk or delete them all. Keep the provisioner on a Unix user of its own; its status warns when agent sessions run on
  its node (it can't see other processes of that user).
- Each machine's node keys are kept on the provisioner (`state_dir/keys`), so a paused machine resumes as the same
  node; destroying it deletes them (and pausing does, with `pause: { keep_key: false }`). They're encrypted to a key in the same directory, so what protects them is the
  provisioner's Unix user and its file permissions, as for the provider's token.
- Snapshots carry the box's disk. Use `pause: { mode: destroy }` for profiles whose boxes handle secrets you don't want
  kept at the provider.
- Agents on a machine are the profile's team's agents: they get what your policy gives `machine:machines/build`,
  never anything given to a node by its name.
- On a node whose control plane it doesn't trust (`control.untrusted`, such as a hosted one), the plugin gets no events
  from it (`node.idle`, `lease.idle`, `lease.queue`), since a forged one could wake boxes or pause them: run the
  provisioner on a node of a control plane you run, or pause boxes by hand there, until events are signed.
