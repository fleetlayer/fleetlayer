# fleetlayer-leases

Leases for agents across a fleet. A lease is a claim on something for a while, held by a session or a script:

- **A slot**: a build server takes one big build at a time, so agents on every machine take a slot of `build-server`
  before a heavy build and wait their turn when both are taken. Nothing else changes: the slots only keep big jobs
  from running at once.
- **An approved claim**: a session asks for a mail filter while it watches CI. The person approves that filter once;
  the service that owns filters creates it when the lease starts and removes it when the lease ends. Fleetlayer keeps
  the lease, the approval and the expiry; the service keeps only the filter.

Every lease ends on its own: when its holder releases it, at its time limit (TTL), or when its holder dies. A holder
is a session (it stops running, its node goes offline, or it stays idle too long) or, for a script, a process (it
exits). A kind with `ttl: session` gives a session's lease no time limit: it lasts as long as the session works, for
months if need be, and ends when the session stops or stalls.

It's a node plugin that ships with Fleetlayer as `fleetlayer-leases`. One authority keeps every lease: run it on a
machine that's always on (a home server, a VPS). Agents everywhere reach it through a tool its node shares, so the
control plane checks every call against the access policy and writes it to the audit log, and `fleetlayer lease` is
the command line for it.

## Setup

On the always-on machine, in `node.yaml`:

```yaml
plugins:
  - name: leases
    command: fleetlayer-leases
    grants: [fleet.query, access.check, event.publish, message.send, reading.publish]
    # add reading.subscribe when a kind admits by headroom (admit:, below)
    config:                                   # all optional
      settings: ~/.config/fleetlayer/leases.yaml
      state_dir: ~/.local/state/fleetlayer/leases

tools:
  - name: leases
    command: fleetlayer-leases
    args: [serve, --caller, "{caller}"]
    allow: ["*"]                              # who may take leases: <tab>@<node> patterns
    check_calls: true                         # every call checked and audited by the control plane
    call_targets:
      acquire: ["/kind"]                      # so rules can name a kind: tool:leases/acquire/build-server@<node>
```

What each grant is for: `fleet.query` to see which sessions still run (a lease ends with its session),
`access.check` to ask the access policy about kinds that need approval, `event.publish` for kinds with events,
`message.send` to tell a session its lease started or ended while it wasn't waiting, `reading.publish` for the
readings below. Leave out what you don't use: a fleet with only build slots needs `fleet.query`, `message.send` and
`reading.publish`.

Then the kinds, in the settings file:

```yaml
kinds:
  build-server:
    description: Heavy builds and test runs on the build server
    slots: 1                    # one held at a time; the rest wait in turn
    ttl: 2h                     # a lease's limit unless --ttl asks for less (default 2h)
    max_ttl: 6h                 # the most --ttl may ask for (default 24h, or ttl if longer)
    idle: 30m                   # a session holder idle this long loses it (default 30m; --idle may ask for less, not more)
  build-server-light:
    description: Checks that don't link (fmt, check, clippy)
    slots: 3

  terraform:
    description: One session at a time per Terraform component
    slots: 1
    per: component              # counted per component: a lock per named thing
    ttl: 8h
    payload:
      required: [component]
      fields:
        component: '[a-z0-9_-]{1,40}(/[a-z0-9_-]{1,40})?'

  gmail-filter:
    approval: true              # the access policy decides each new payload, once
    ttl: session                # a session's lease lasts while the session works (below)
    stalled_after: 6h           # ...and ends once it's been blocked on the person this long (default 6h)
    max_per_holder: 5
    events: leases              # lease.started and lease.ended go to this channel
    applier: ["-@mail-box"]     # the service that applies its leases (below); `*` matches any characters
    payload:
      required: [account, query]
      fields:                   # each field's value must match its pattern
        account: '[a-z0-9_-]{1,40}'
        query: '.*\bfrom:\S+.*'
```

The plugin reads the file again within 15 seconds of a change: no restart. Check an edit first with
`fleetlayer-leases check` (or `check <file>`), which lists every problem at once. A saved file with a mistake keeps
the last good kinds running, and the plugin reports the problem.

| Field | |
|---|---|
| `slots` | At most this many held at once; the others wait, first come first served. Leave it out for no limit. |
| `per` | Count `slots` per value of this payload field instead of for the whole kind: a lock per named thing. `terraform` above lets one session hold `racks/us` while another holds `dns`, and a second session asking for `racks/us` waits in that component's own line. The field must be one of the payload's `required` fields, with a pattern; its value is kept in one spelling (trimmed, lower case, no empty or `./` path parts), so `Racks//US/` and `racks/us` are the same lock. The policy decides who may take a lease of the kind (`tool:leases/acquire/<kind>`), not which values: anyone who may take it may lock any value its pattern allows. |
| `ttl`, `max_ttl` | The time limit a lease gets, and the most a caller may ask for with `--ttl`. `ttl: session`: a session's lease has no time limit and lasts while the session works (a mail filter kept while a coordinator watches CI for months); a script's still gets 2h, and a session that passes `--ttl` gets that. Only for a kind without `slots` (a slot must come back when its holder rests); `max_per_holder` then bounds how many one session keeps. |
| `idle` | A held lease whose session has been idle (or waiting on the person) this long ends. `--idle` sets it per lease. Not for a session's lease under `ttl: session`: resting between events is what such a session does. |
| `stalled_after` | Only with `ttl: session`: a session's lease ends once its session has been blocked on the person (a permission prompt or a question nobody answers) this long. Default 6h. |
| `approval` | Each new payload is decided by the access policy (below) before the lease can start. Needs `payload`. |
| `payload` | The kind takes a JSON object of strings, at most 600 bytes: `required` fields, a pattern per field in `fields` that must match the whole value, and `others: true` to allow fields not named. Control and invisible characters (zero-width, direction marks) are refused, so the person sees everything they approve. Leave it out and the kind takes none. |
| `max_per_holder` | The most leases of this kind one holder may have at once. |
| `events` | A channel for `lease.started` and `lease.ended` events. Leave it out for none. |
| `stuck_after` | The first in line waiting this long, with no slot changing hands meanwhile, is a problem (default: the ttl). A long queue that keeps moving isn't stuck. |
| `description` | One line for `list`. |

## Taking a lease

For one command, `lease run` takes the lease, runs the command, and releases it when the command ends, however it
ends (its exit, an error, a signal it passes on to the command), with the command's exit code (128 plus the signal's
number when a signal ended it):

```sh
fleetlayer lease run build-server --reason "release build" -- cargo build --release
```

The lease is tied to `lease run`'s own process, so even a `kill -9` of it releases the slot within seconds. Since it
ends with the command, its limit is the kind's `max_ttl` rather than its `ttl` (a two-hour test run keeps its machine).
If the command is still running near that limit, `lease run` warns on stderr 10 minutes before it, and again when the
lease ends, since the command then runs without the lease. Options:
`--reason` (default: the command), `--payload` (for a kind that takes one: a `per:` kind's lock names its thing,
`--payload '{"repo":"acme/web"}'`), `--or <kind>`, `--ttl`, `--priority`, `--at`. For a lease that spans several commands, `acquire`
and `release`:

```sh
id=$(fleetlayer lease acquire build-server --reason "release build" --wait)
cargo build --release
fleetlayer lease release "$id"
```

Only a lease's holder may release it (a script on the holder's node counts as `-@<node>`; the node's own admin
socket may release any): another session's `release` is refused, naming whose it is, even after the lease ended.

`acquire` prints the lease's ID on standard output once it's held, and the rest on standard error. Without `--wait`,
it fails at once when every slot is taken, naming who holds them; with `--wait` it waits its turn, saying where it is
in line. Other options: `--ttl 30m`, `--idle 1h`, `--payload '{"account":"<account>","query":"from:ci@example.com"}'`,
`--pid <pid>`, and `--at <node>` for the authority (default `$FLEETLAYER_LEASES`, else the one `leases` tool this
session may use).

**Priority, for a deploy someone is waiting on.** `--priority` (on `acquire` and `lease run`) puts the request ahead of
everyone waiting, never ahead of a holder; priority requests among themselves go in the order they came. Only callers
the leases settings name may ask for it, anyone else is refused:

```yaml
priority: ["-@agents", "deploy@agents"]   # <tab>@<node> patterns, * any characters; a script is -@<node>
```

`fleetlayer lease list` marks such a request "(priority)". Give the right to the deployer (and to people's own
scripts, if you like), not to agents in general: a priority request pushes everyone else back. The names are as
trustworthy as the node's boundary: any process of a node's Unix user can claim `-@<node>` or its sessions' names, so
the list is for coordination between your own roles, not a lock against that node's agents.

While it waits, `acquire --wait` says once which request is in line ("In line as lease #14"). With `--json`, that's a
first line on standard output, as soon as the request is in line, before the final one:

```sh
fleetlayer --json lease acquire build-server --reason "release build" --wait
{"id":14,"kind":"build-server","phase":"waiting","position":2}
{"id":14,"kind":"build-server","phase":"held","holder":"-@worker",...}
```

A program that can't call `lease list` (its node may not) follows that request with `fleetlayer lease wait 14` and
withdraws it with `fleetlayer lease release 14`. A request that starts at once prints only the final line; with
`--or`, the first line is the first kind's request, with the others under `or`. If the request is lost (the
authority's grace ran out while it couldn't be reached) and a new one takes its place, a new first line gives the new
ID. Ctrl-C, or a kill (SIGTERM, SIGHUP), while `acquire` waits withdraws the request at once.

```sh
fleetlayer lease list          # every kind: who holds, who waits, who's asking, and what ended lately
fleetlayer lease show 14       # one lease, or how it ended
fleetlayer lease wait 14       # wait until a lease that asks or waits is held
fleetlayer lease release 14
```

A kind with `per` takes one value per lease. To hold several things at once (a change that touches two
components), take one lease each, always in the same order (sorted), so two sessions after the same two can't each
hold one and wait for the other:

```sh
for c in dns racks/us; do      # sorted
  ids="$ids $(fleetlayer lease acquire terraform --reason "move the DNS records" --payload "{\"component\":\"$c\"}" --wait)"
done
```

Only the holder's node may release a lease (the node is the trust boundary: any process of its user can act for any
of its sessions). On the authority's machine, `fleetlayer-leases release <id>` ends any lease, and
`fleetlayer-leases list` shows them all without going through the control plane.

### Who holds it, and when it ends by itself

| Holder | Tied to | Ends when |
|---|---|---|
| A session (`acquire` run by an agent) | The session, by its `<tab>@<node>` | The session stops running (after 2 minutes unseen), its node goes offline (after 5 minutes), or a held lease's session stays idle or waits on the person for the idle limit. Under `ttl: session`: only once it's been blocked on the person for `stalled_after`, never for resting, and never at a TTL |
| A script, or `--pid` | A process on the caller's machine | The process exits: a keeper (`fleetlayer lease keep`, started in the background by `acquire` as soon as the request is in line) watches it, holds a connection to the authority while it lives, and releases the lease (or withdraws the request from the line) within seconds of it exiting, a `kill -9` included. If the keeper itself goes away, the lease ends 2 minutes later |

If the connection drops while a caller waits with `--wait` (the authority, its node or the control plane
restarting), `fleetlayer lease acquire --wait` and `lease run` ask again by itself for up to ten minutes, the
authority's own node restarting included (its plugin not up yet, the connection cut mid-read, or the plugin dropping
the call as it stops). Each `acquire` carries a
request key it keeps across those tries, and the authority answers a try with the same key (from the same holder, for
the same kind) with the same request: still in its place in line, or held if it started meanwhile. A request in line
with nobody waiting on it leaves the line after a minute (a caller that was killed doesn't hold the line up), and it
survives a restart of the authority for that minute too. Meanwhile, once its caller has been away 15 seconds, a slot
that frees goes to the next caller who's there: the one away keeps its place and is next again when it's back. A request without a key (another client) from a session
leaves the line as soon as its caller stops waiting, and one from a script after the minute. A keeper cut off from the
authority longer than its grace takes a new lease for the same process when it can reach it again.

A caller's connection ending is noticed even though the authority's node keeps the tool's server for the caller to
come back: the node cancels the calls the caller left running (MCP's `notifications/cancelled`), and the server stops
them, so a wait nobody follows any more doesn't stay attached to its request. (Before, a request whose caller died could
stay in line until someone released it by hand.)

Every lease also ends at its TTL, except a session's under `ttl: session`. A session-tied lease suits work done in the agent's own turns. For a long build in
the background, tie the lease to the build's process (`--pid`), or keep waiting for it in the foreground: an agent
that ends its turn is idle, and loses the lease after the idle limit. If the authority can't read the fleet (its node
isn't linked), sessions are left alone, and the plugin reports it after 5 minutes.

A session that isn't waiting on the call when its lease starts or ends by itself (an approval came through, the TTL
passed) gets a message saying so, from `plugin:leases@<node>`.

### Fencing numbers: a lock that ran out can't finish its write

A holder can lose its lease without knowing: its machine slept past the TTL, or it ran a step longer than the lease's
idle limit. A later holder then has the lock while the first one, waking up, finishes the write it started. Each lease
that starts gets a **fencing number**, higher than any the authority gave before (it starts from the time in
milliseconds, so even a state file started afresh never gives an old one again):

- It's the lease's `fence` (`fleetlayer lease show`, `--json` answers), printed when the lease starts, and
  `$FLEETLAYER_LEASE_FENCE` for the command `lease run` runs.
- `fleetlayer lease check <id> --fence <n>` exits 0 while that lease holds with that number, and 1 (with why) once it
  has ended, run out, or never had that number. The `check` tool answers the same as `{current, why}`.
- Check just before a write the lease guards. Where the thing written can keep a number (a tag on the resource, a
  field in its state), store the fence with each write and refuse one lower than stored: that also stops a write that
  was already on its way when the lease ended, which no check before it can. A model checks both
  ([Internals](../internals.md#leases-a-lock-that-ran-out-cant-finish-its-write)).

## Approval

For a kind with `approval: true`, a new lease first asks the access policy: verb `write` on
`service:leases/<kind>/<key>`, as `plugin:leases@<node>`, with the holder, reason and payload as the justification.
`<key>` is the first 16 hex digits of the SHA-256 of the payload's canonical JSON (keys sorted), so the same payload
always has the same key. The policy decides as it does anything else:

```yaml
ask:
  - who: "plugin:leases@*"
    can: write
    to: "service:leases/gmail-filter/*"
    for: 365d                  # an approved payload starts at once for every session for a year
```

- A lease whose reason and payload together are too long to show the person whole (over 1000 characters) is refused,
  never put to them cut short.
- The person sees an approval request naming the holder, the reason and the payload
  (on Needs you in the dashboard and the phone app, `fleetlayer admin approvals list`, or wherever `access.ask` events
  reach them). Approving it approves that
  payload of that kind for every session, because the request is the plugin's: the next session that asks for the
  same payload starts at once.
- While it waits, the lease is `asking`: `acquire` returns at once with its ID unless `--wait`, and the session gets a
  message when it starts. A refusal ends it; nobody answering within a day ends it.
- Without an `ask` rule, Fleetlayer's default asks first for `write` (30 days). A fleet whose policy has `ask: []`
  allows every payload at once unless a rule like the one above asks.
- An approval lasts as long as its rule's `for:`. Revoke it sooner under Standing approvals on the dashboard's Access
  tab (under People), or with `fleetlayer admin approvals revoke <id>` ([Taking an approval back](../approvals.md#taking-an-approval-back)); the
  next lease with that payload asks again. A `deny:` rule on its target refuses that payload for good.

## Events: for the service that acts on a lease

A kind with `events: <channel>` publishes on that channel, with the kind as the subject:

- `lease.started`: `body.lease` says which lease and when (`id`, `kind`, `holder`, `phase`, `startedAt`,
  `expiresAt`...), and `body.firstOfKey` is true when no other held lease has the same payload: create the filter.
- `lease.ended`: `body.lease` adds `endedAt`, `why` (`released`, `expired`, `idle`, `stalled`, `session_gone`, `node_gone`,
  `process_gone`, `cancelled`, `kind_removed`, `not_applied`, `ended_by_person`) and `by`, and `body.lastOfKey` is true when no held lease has the same
  payload any more: remove the filter. Only leases that started have an ended event.

Events never carry what a lease claims or why (its payload, `payloadKey` or reason): a channel's subscribers may be
another person's agents. The service reads those with `fleetlayer lease list --json` or `lease show <id> --json`,
which give them whole to the kind's `applier:` (below).

Events are kept in the plugin's state file (its outbox) with the change that made them, and sent in order until the
control plane takes them, so a node that was unlinked, or a plugin that restarted, delays an event but never loses
it; an outbox event waiting more than 5 minutes is a status problem. A lease's events go to the channel it got when
it started, so a lease of a kind removed or changed since still ends with an event. `body.seq` is 1 for started and 2
for ended, and each event has a `dedupeKey` (`lease:plugin:leases@<node>:<epoch>:<id>:started`, where the epoch is
random per state file, so a state file started afresh never repeats a key), so a repeat is dropped. A service that
was down catches up with `fleetlayer lease list --json --all`: the held leases, and every lease that ended in the
last day. The plugin publishes as `plugin:leases@<node>`, which needs `publish` on the channel. Events go to whoever
subscribes to the channel, and to its fallback session when nobody does.

### The service that applies a kind's leases

A claim only means something if its service can act on it: a mail filter on an account the service doesn't sign in to
would go held and do nothing. Name the service in the kind's `applier:` (`<tab>@<node>` patterns; a script on a
machine is `-@<node>`), and it gets two commands:

- **`fleetlayer lease values <kind> <field> <value>...`** says which values it takes for a payload field (the
  accounts it can filter). From then on a request naming another is refused at once, before anyone is asked to approve
  it, with the values it takes. `fleetlayer lease list --kind <kind>` shows them, so look there before you ask. Say
  it again when the list changes, such as at the service's start; with none given, the kind takes nothing until it
  does.
- **`fleetlayer lease applied <id>`** after it acted on a held lease (`lease show` gives `appliedAt`), or
  **`fleetlayer lease applied <id> --failed "<why>"`** when it couldn't: the lease ends (`why` is `not_applied`, the
  reason in `detail`), and its holder is told. A lease never sits held with nothing behind it.

A kind with no `applier:` takes any value its patterns allow, as before.

## Access control

With `check_calls: true`, each call is decided as `call` on `tool:leases/<tool>@<node>`, and `acquire` as
`tool:leases/acquire/<kind>@<node>`:

```yaml
only:
  - who: "*@scraper"
    can: call
    to: ["tool:leases/list@*"]                      # may look, may not take
deny:
  - who: group:untrusted-input
    can: call
    to: "tool:leases/acquire/gmail-filter@*"
```

Connecting at all is `use_tool` on `tool:leases@<node>`, which Fleetlayer's default asks the person about once per
session (30 days): allow it for your agents in the policy (`allow: [{who: "*", can: use_tool, to:
"tool:leases@*"}]`). The tool's `allow:` in `node.yaml` is checked as well.

The holder is the caller the control plane recorded when the connection opened (`{caller}`), never what the caller
says. A script's caller is `-@<node>`.

### People ending a lease

From the dashboard's Leases page (Fleet > Capacity, **All leases**), a person ends a held lease (**Release**) or one
that waits (**Cancel**). The call
reaches the plugin through the control plane as that person (`POST /v1/plugins/call`, method `release`), and the plugin
ends it only when the access policy lets them `close` the holder's session: its owner, or an admin. It ends as
`ended_by_person`, with `by` the person, and the holder gets a message saying who ended it. The page asks the plugin
for each lease's payload and reason the same way (`list`), so a person sees what another person's lease claims only
as that person's own agents would. The plugin takes `release`, `show`, `list` and `turns` (below) from people,
nothing else.

### Builds that take turns

When a machine is short of room ("strained" or "critical" in its `capacity.host` reading) while two or more sessions
work on it, and no kind of lease names it, the dashboard's Machines tab (under Fleet) offers **Let them take turns** on its
card.
One tap calls the plugin's `turns` method as that person (`{"machine": "<name>", "on": true}`), which needs `write` on
`service:leases/kind/<machine>`. The plugin adds a kind named after the machine with one slot, and messages each
session working on any of its nodes to run builds and test runs with `fleetlayer lease run <machine> -- <command>`.
The card then reads "Builds on <machine> take turns now." with **Stop**, which removes the kind (`"on": false`),
ending its leases. These kinds live in the plugin's state file, never in your settings file; a kind your settings
give the same name wins, and `turns` refuses to add one over it. The `lease.kind` reading marks them `turns: true`.
An agent can do the same with the `turns` tool.

### What another person's agents see

Every agent may see the queue: which kinds are held, by whom, who waits and in what order. What a lease claims is
the holder's. On a control plane with more than one person, `lease list` and `lease show` give a lease's payload, reason and
how it ended (`detail`) only to:

- its holder and other callers on the holder's machine;
- the kind's `applier:`;
- a caller the access policy lets `read` the holder's session (that person's own agents).

Anyone else sees the lease with `"hidden": true`, the reason "(another person's)", and only its place and times. Each
answer asks the policy once per holder, only looking (whether the caller may `read` the holder's session), and keeps
the answer a minute; a check that fails hides it, is logged once every 10 minutes, and is asked again next time. A busy refusal, a waiting line
and a stuck queue's status name who holds a slot, with reasons only for holders on the asker's own machine. With one
person, nothing changes.

Events and the `lease.kind` reading (the dashboard's Leases page) show who holds and waits, never what a lease
claims or why. Only the plugin's own socket (the node itself, a caller of none) gets everything, so run the leases
plugin on a machine of an admin's.

## Queue figures, and what more room would cost

**Held but idle.** A lease held while its holder's session rests (idle, or waiting on the person) is room nobody
uses: the `lease.kind` reading counts it apart (`heldIdle`: how many now, and seconds in the last hour and day), and a
wait behind such a holder isn't a real wait (`waits.realHour` counts only the others). More slots wouldn't have saved
those waits, so capacity decisions read the real ones. A short `idle:` on light kinds (5m to 10m) ends leases whose
sessions stopped using them.

**Alerting when builds really wait.** A kind's `alert` publishes one `lease.slow` event on the `capacity` channel
when its real waits pass it, and `lease.ok` when they're back under it. It names the leases held for a whole session
(`sessionHolds`), the usual cause on a one-slot kind: `lease run` gives the slot back when its command ends.

```yaml
kinds:
  build-server:
    slots: 1
    idle: 10m
    alert: { wait: 10m, count: 3, within: 1h }   # 3 real waits of 10 minutes or more within an hour
```

The event's body has the numbers: `kind`, each wait (`holder`, `secs`), how many wait now (`waiting`), who waited
(`waited`), the held-but-idle seconds in the window (`heldIdleSecs`), the alert and the slots. Subscribe a session
that decides on capacity (`fleetlayer subscribe capacity`); it hears once per slowdown, not every round.

The authority keeps a week of finished waits and publishes, per kind, the last hour's and day's: how many, the
typical and longest wait, and the **agent-hours lost**: time callers spent blocked on `--wait` (a wait still going
counts as it goes; a caller that gave up isn't counted). Kinds the person approves are left out: their wait is for a
person, not for room. A caller using `--or` waits in each kind's queue, so it shows in each one's live figures; the
wait it finishes counts once. Name what one more slot would cost, and the Capacity tab
puts the two side by side ("2.3 agent-hours lost waiting; a second build VM would cost about 0.45 EUR an hour"):

```yaml
kinds:
  build-server:
    slots: 1
    extra_capacity: { per_hour: 0.45, currency: EUR, what: a second build VM }
```

## Signals for the session that owns a kind's machine

Two signals tell the session that runs a build box when it can be paused and when it's needed again:

```yaml
kinds:
  build-1:
    slots: 1
    alert_wait_after: 5m     # lease.queue: someone has waited 5 minutes for a slot
    idle_after: 30m          # lease.idle: nobody has held, waited for or asked for a slot for 30 minutes
    signals: capacity        # the channel (default capacity, where lease.slow goes too)
    start_down: "no server yet"   # marked down when the authority first sees this kind
    up_when_node_back: build-1    # marked up when the box's node comes back online after a pause
```

- **`start_down`** marks a kind down, with that reason, the first time the authority sees it in its settings (a box
  added before its server exists). After that the stored state wins: a reload never undoes `kind up`, and kinds that
  existed before this setting was read aren't touched.

- **`lease.queue`** trips once someone has waited `alert_wait_after` for a slot, and clears once no one has (a slot
  started for them, or they gave up). While it stays tripped it's said again every 15 minutes (or `alert_wait_after`
  if longer), with `reminder: true`, so one missed event doesn't leave a box asleep. Body `{kind, state:
  tripped|cleared, waiting, oldestWaitSecs, since, alertWaitAfterSecs, slots, reminder}`.
- **`lease.idle`** trips once the kind has had no holder and nobody waiting or asking for `idle_after`, and clears
  the moment someone takes or asks for a slot: that is the earliest sign the box is wanted. Body `{kind, state,
  since, idleSecs, waiting, idleAfterSecs, slots}`. Idle time counts from when the authority started, the first
  time, and is kept across its restarts. A kind marked down is never idle (it's already paused): nothing trips
  or clears while it's down, and its idle time starts again when it's marked up.
- One event each way, never repeated, with the kind as the subject, through the same outbox as `lease.started`: a
  node that was unlinked delays one but never loses it. The `lease.kind` reading shows `queueAlert`, `idle` and
  `idleSince`.

**Worked example: a rented build box that's paused when idle.** `build-1` is a rented server that takes builds only
when the own build server is busy (a [pool](#pools-own-machines-first-rented-boxes-as-overflow)), deleted (after a
snapshot) when idle and recreated when builds queue for it. The session that owns it (its Terraform) needs to hear
both, and no lease may start while the box is gone:

1. The kind and the pool:

   ```yaml
   kinds:
     build-1:
       slots: 1
       alert_wait_after: 2m     # someone has waited for the box (counted from when overflow began)
       idle_after: 30m          # nobody has used the box for half an hour
   pools:
     build:
       members: [{kind: docspring-dev, tier: 0}, {kind: build-1, tier: 1}]
       overflow_after: 5m
   ```
2. The owning session subscribes, with `--start` so an event brings it back:
   `fleetlayer subscribe capacity --subject build-1 --start --cwd ~/infra`.
3. `lease.idle` (tripped): it marks the kind down (`fleetlayer lease kind down build-1 --reason "paused: idle"`),
   then snapshots and deletes the box. A down kind starts nothing, so no build is sent to a box that isn't there;
   builds that overflow wait in its line instead.
4. `lease.queue` (tripped, its body says `down: true`): a build has waited for its own machine for five minutes and
   for the box for two. The session recreates the box, waits until it answers, and marks it up (`fleetlayer lease
   kind up build-1`); the first build in line starts there, and `lease.queue` clears.

A box rented by the [machines plugin](machines.md#machines-as-lease-kinds) does steps 3 and 4 itself (`lease:` in
its profile, with `idle: { pause_after: lease.idle }` and `wake: { on: lease.queue }`), and never pauses while a
lease of it is held.

Instead of marking it down, a node on the box with the capacity plugin and `admit: {machine: build-1, node:
build-1}` on its kind does the same by itself: a deleted box sends no reading, so its room is unknown and nothing
starts there (it fails closed). That needs the box enrolled as a node each time it's recreated.

A capacity [watch](capacity.md#watches-an-event-when-a-figure-stays-past-a-threshold) with `unless_lease` adds a
second opinion from the box itself ("CPU under 5% for an hour, and no lease of build-1 in use") for a box that also
runs work outside leases.

## Pools: own machines first, rented boxes as overflow

A pool is several kinds taken as one, cheapest first:

```yaml
pools:
  build:
    description: Heavy builds, on our own machines unless they're all busy
    members:
      - {kind: build-server, tier: 0}
      - {kind: rented-build, tier: 1}
    overflow_after: 5m
  build-light:
    members: [{kind: build-server-light, tier: 0}, {kind: rented-build-light, tier: 1}]
    overflow_after: 2m
```

- A pool's name is used wherever a kind's is: `fleetlayer lease acquire build --wait`, `lease run build -- …`. It
  can't share a name with a kind. A pool has one to 16 members.
- A lease of the pool takes any free slot among the members that are up, at once, the lowest tier first among those
  free at that moment. A build never waits for a tier: it waits only when every member that's up is full, and then
  in every member's line at once, as `--or` does, taking whichever frees first.
- Tiers and `overflow_after` decide when to **start** a box, not who may use one that runs: a member that's down gets
  its `lease.queue` once the pool's requests have waited `overflow_after` with every member that's up full, the
  lowest-tier member that's down first (a higher one only once every lower one is up). Whatever wakes boxes on that
  signal marks the member up, and builds take it at once. Stopping a box stays `lease.idle`.
- When every member that's up refuses for room rather than being full of holders (its [admission](#admitting-by-headroom-idle-machines-take-builds-safely)
  says no: a laptop that's strained, a machine whose room is unknown), no slot is about to free, so the wait is one
  minute instead of `overflow_after`: the lowest member that's down gets its `lease.queue` once every member that's
  up has refused for a minute and the oldest request has waited a minute. The minute keeps a machine flickering
  between strained and fine from waking a box. If any member that's up is full of holders, the wait stays
  `overflow_after`, and tiers still go one at a time.
- A member whose machine nothing starts on `lease.queue` (an always-on server that a memory gate or a person marks
  down, and only they mark up) takes `wakeable: false` on its kind. While it's down, the pool wakes past it: the next
  tier's member that's down gets its `lease.queue` as though this one were up and full, and it gets no pool
  `lease.queue` itself. Without it, a pool whose own machine was held down for hours never woke the paused box above
  it, since only the lowest member that's down is woken.

  ```yaml
  kinds:
    build-server:
      slots: 1
      wakeable: false   # only the memory gate that marks it down marks it up
  ```
- `--exclude <member>` (repeat for more) leaves members out of one request: `scripts/on-dev` does it for a member
  that neither its checkout's `.dev-host` nor the shared `~/.config/fleetlayer/dev-hosts` has a line for, and asks
  the pool again (a checkout's own copy made before the pool grew falls back to the shared line). A name that isn't a member is ignored, so one list serves
  a pool and its light twin. Leaving out every member is refused. A member left out never holds the request up:
  it takes the lowest free tier among the members it did ask for.
- Members keep everything of their own: slots, `admit`, `idle`, alerts and signals. Members can't need approval or
  take a payload, and a pool has at most sixteen.
- A pool can be one of the kinds of an `--or`, or the kind with `--or` beside it: `fleetlayer lease run my-laptop
  --or build -- …` takes this machine's own kind if it's free, and otherwise any member of the pool, by the pool's
  tiers, as a request for the pool would. The caller's own kinds are tried first, in the order given. A pool counts as
  one of the five kinds an `--or` may name, whatever its members. One pool at most, and not beside one of its own
  members (name the pool or the kind): both are refused.
- The lease says which member it got (`kind`) and which pool (`pool`). `lease run` passes both to its command, with
  the lease's ID and fencing number, as `FLEETLAYER_LEASE_KIND`, `FLEETLAYER_LEASE_POOL`, `FLEETLAYER_LEASE_ID` and
  `FLEETLAYER_LEASE_FENCE`.
- The `lease.pool` reading shows each pool's members, their tiers and slots, which are down, and how many requests
  wait; `fleetlayer lease list` and the dashboard's Capacity tab show them too. With `check_calls`, acquiring from a
  pool is decided as `tool:leases/acquire/<pool>@<node>`: name the pool in rules that name kinds.

### Down: a kind whose machine is paused

`fleetlayer lease kind down <kind> --reason "paused: idle"` makes a kind start nothing until `fleetlayer lease kind
up <kind>`; leases it holds run on. Each mark is published as `lease.kind_down` or `lease.kind_up` on the kind's
signals channel (`capacity` by default), saying who did it and why. Its waiting line stays, so `lease.queue` still tells its owner when someone
wants it.

A request that names a down kind (not its pool) waits only when something will start the kind: a kind with
`alert_wait_after` waits, and its `lease.queue` trips once the request has waited that long, whatever the pool's other
members are doing, so the session that starts the box hears someone wants this one. A down kind without
`alert_wait_after` is refused at once, with its reason and what to ask for instead (its pool, or to wait until it's
marked up), rather than leaving the caller waiting for something nobody will do. `--or` passes over it like a full
kind, and a pool's own requests wait in its line as before. `lease list`, the `lease.kind` reading (`down: {since, by, reason}`) and the Capacity tab show it. The
access policy decides who may, as `write` on `service:leases/kind/<kind>`; with Fleetlayer's default rules the person
is asked once, for 30 days. A session on another node than the authority's can't be asked for (the control plane
files approval requests only through the session's own node), so it needs an allow rule, like this one that lets the
session that owns the machine do it without asking:

```yaml
allow:
  - {who: "infra@agents", can: write, to: "service:leases/kind/rented-build"}
```

A box someone starts again without `lease kind up` (another agent resumed it by hand) would stay down, idle, while
builds queue. When the box runs a Fleetlayer node, name it in `up_when_node_back: <node>` on the kind: once that node
has been offline for 10 minutes since the mark, its coming online again marks the kind up, published as
`lease.kind_up` by `leases (up_when_node_back)`. Online is the control plane's word, from the node's own connection.
A kind marked down while its node stays online (a running box taken out by hand) stays down until the node has been
offline that long. A node that drops and comes back sooner, as one can while its box is being paused, leaves the kind
down and starts the 10 minutes again.

There's no automatic down from probing the box's address: a deleted box's address can come back as someone else's
machine, so a successful connection proves nothing.

## Admitting by headroom: idle machines take builds safely

A kind can start its leases only while a machine has room, so a laptop or a home server takes builds when it can
spare them and stops taking them before it runs short. It reads the machine's `capacity.host` reading (from the
[capacity plugin](capacity.md)) and, optionally, the person's presence:

```yaml
kinds:
  laptop-build:
    slots: 2
    admit:
      machine: laptop        # the machine's capacity reading's key (its hostname), or its node's name
      node: laptop           # trust that reading only from this node (optional, recommended)
      worst_state: busy      # ok or busy (default busy): strained and critical never admit
      memory_free: 8G        # at least this available (K, M, G, T)
      on_power: true         # not on battery
      presence:              # only while this person is in one of these states
        person: alex
        node: home-presence  # the presence authority's node (required: any node could claim alex is away)
        in: [away, asleep]
      fresh: 2m              # a reading older than this means room is unknown (default 2m)
```

- `machine` is the key of the machine's `capacity.host` reading (the machine's name; a Mac's LocalHostName, something
  like `nathans-macbook`), or the name of its node when that node reports one machine. Only fresh readings count for
  that: one left under a name the machine had before isn't a second machine.
  With a name that matches neither, `fleetlayer lease list` says so under the kind and names the machines that do
  have readings.
- A waiting lease of the kind starts only when a slot is free **and** every rule holds on the newest readings. No
  reading, a stale one, or no presence reading for the person means room is unknown, and nothing starts either: it
  fails closed. Readings from any node but the named ones are ignored.
- Losing room **never ends a held lease**: it stops new starts only. When the machine runs short (not when room is
  merely unknown), each holder gets one message ("No room for more laptop-build work now: laptop is strained: memory
  92% used. Finish what you're running under lease #12, then release it"). A holder is told again only after room has
  held for five minutes, so a machine hovering around a threshold doesn't message anyone every round.
- `acquire` without `--wait` says why there's no room; `fleetlayer lease list` shows it under the kind ("no room,
  starts nobody: alex is present (this kind runs only while away or asleep)"), and so do the `lease.kind` reading and
  the dashboard's Capacity tab. A queue that waits for room on purpose isn't reported as stuck.
- The authority's node needs the `reading.subscribe` grant for it (it asks for the newest `capacity.host` and
  `presence` readings each round), and the access policy must let it `read` the machine's node and the presence
  authority's node: readings it may not read never reach it. When the readings can't be read for five minutes, the
  plugin's status says why.

**Extra room, not another queue:** `--or` names other kinds that would do as well. Without `--wait` it takes the
first that can start; with it, it waits in every queue and takes whichever starts first, withdrawing its other places
(or releasing one that started in the same moment). So a laptop kind becomes extra room beside the build server:

```sh
id=$(fleetlayer lease acquire build-server --or laptop-build --reason "full test run" --wait)
```

`fleetlayer lease show "$id"` (or `--json` on `acquire`) says which kind it got, so the script knows which machine
to build on. Up to five kinds in all, none that needs approval; `--payload`, `--ttl` and `--idle` apply to every kind
named, so they must suit them all.

Room is decided only on the authority's word: the agents that hold leases never check the machine themselves, and
nothing is ever stopped or killed.

## Build slots for `scripts/on-dev`

Fleetlayer's own `scripts/on-dev` and `scripts/build-images` take a build slot first when the machine has a helper:
`$FLEETLAYER_DEV_SLOT`, `.dev-slot` at the checkout's root, or `fleetlayer-dev-slot` on PATH. With
`scripts/fleetlayer-dev-slot` (and a `fleetlayer` with `lease run`), `on-dev` runs its whole command under `lease run`:
one slot, held only while the command runs, released however it ends. Another helper is called as `acquire <reason>`
(prints an ID once a slot is free) and `release <ID>` around each remote command. `scripts/fleetlayer-dev-slot` is
the helper on `fleetlayer lease`:

```sh
echo scripts/fleetlayer-dev-slot > .dev-slot       # in a checkout
ln -s "$PWD/scripts/fleetlayer-dev-slot" ~/.local/bin/   # or for every checkout on this machine
```

It takes a lease of the build host's slot name (the second word of its `.dev-host` line, which the scripts pass as
`$FLEETLAYER_DEV_SLOT_RESOURCE`; `build` when the line has none (a kind, or a pool of build hosts whose light slots are the pool `build-light`), `$FLEETLAYER_DEV_SLOT_KIND` to choose another),
or of that name with `-light` for the commands that don't link (fmt, check, clippy: on-dev sets
`FLEETLAYER_DEV_SLOT_CLASS=light`). With two build hosts, `build-a` and `build-b`, the authority has four kinds:
`build-a`, `build-a-light`, `build-b` and `build-b-light`. The lease is tied to the calling script's
process, so a killed `on-dev` releases its slot within seconds. When a machine has a helper and no slot can be taken,
the scripts don't build (unlimited builds are what the slots prevent): they stop with exit code 75.
`FLEETLAYER_DEV_SLOT=none` builds without one, on purpose. `build-images` builds in the background on the build
server, so it holds its slot until the build's status file appears (at most two hours). The same helper works for
any project's scripts.

**From a pool.** A line `pool build` in `.dev-host` (or `$FLEETLAYER_DEV_POOL`) makes `on-dev` take its slot from
that [pool](#pools-own-machines-first-rented-boxes-as-overflow) (`build-light` for light commands), and build on the
host line whose slot name is the member the pool gave:

```
pool build
build-server.lan build-server 12G 6G
rented-build.example rented-build 12G 6G
```

Each host keeps its own warm `target/` per checkout. `sync` and `clean` take no slot and use the line picked from the
checkout's name, as without a pool.

## Watching it

- **Readings**: `lease.kind`, one per kind, key the kind's name: `{slots, description, approval, leases, ended, held,
  waiting, asking, oldestHeldSince, oldestWaitingSince, holders, machine, room, waits, extraCapacity}` (`leases`: the
  kind's leases held, then waiting in turn, then asking, and `ended`: the ones that ended in the last day, newest first
  with `endedAt`, `why`, `whyWords` and `by`; each lists at most 50, `{id, phase, holder, requestedAt, startedAt,
  expiresAt, approval, priority, appliedAt}`, never a lease's payload, reason or `detail`; `applier`: whether a service applies the kind's claims; the dashboard's Leases page shows them;`machine` and `room` for a kind with `admit`:
  `room` is null when it has room, or why not; `waits` the last hour's and day's finished waits, `{count, p50Secs,
  p95Secs, longestSecs, agentHoursLost}`, and `blockedNow`, the callers waiting on the call now; `queueAlert`, `idle`
  and `idleSince` for [signals](#signals-for-the-session-that-owns-a-kinds-machine); `down` and `pools`, each
  `{pool, tier}`), published on every change and every 15 seconds. `lease.pool`, one per pool: `{members: [{kind,
  tier, slots, held, waiting, down}], waiting, overflowAfterSecs, description}`. `fleetlayer readings lease.kind`
  reads them anywhere in the fleet.
- **Status** (`_fleetlayer.dev/plugin/status`), a problem only for the authority's own faults: a kind's queue is stuck (its first in line waited past `stuck_after` since it joined or since the slot last changed hands, whichever is later), the settings
  can't be read, the readings `admit` needs can't be read, the fleet can't be read for 5 minutes, or its loop hasn't finished a round for 3 minutes. A problem
  turns the node's health and heartbeat red, so the node's own monitoring catches it.
- **A lease that ran into its TTL** isn't a fault of the authority, so it never touches the node's health. Its holder
  gets a message (how long it was held, that it's released, and to pass a longer `--ttl` or release it next time), and
  a `lease.expired` event goes to the kind's `signals` channel (`capacity` by default), the kind as its subject:
  `body.lease` (the ended lease), `body.ttlSecs`, `body.heldSecs` and `body.authority`.
- **Log**: every start and end, with the whole lease, in `log.jsonl` in its state directory (cut to its newest half
  past 8 MB).

## Moving it

All its state is the state directory (`state.json`, its backup `state.json.bak`, `log.jsonl`), and its settings are
the one file. The state file is written whole and flushed to disk; if it can't be read at start (a disk fault), the
plugin starts from the backup, the state before the last change, and says so in its log.
`fleetlayer move leases <machine>` carries both to that machine's node ([Moving a piece](../guides/moving.md)); add
the `tools:` entry there too, and point `$FLEETLAYER_LEASES` at the new node if you set it. Leases survive the move:
a process-tied lease's keeper reconnects within 2 minutes of the authority starting again.

## Trust

The authority is only as trusted as its node's Unix user: any process of that user can talk to its socket and end
any lease. Agents elsewhere reach it only through the shared tool, as themselves. Its approvals are requests in its
own name (`plugin:leases@<node>`), so give that name no more reach in the policy than its node's agents have, or run
the authority under a Unix user of its own.
