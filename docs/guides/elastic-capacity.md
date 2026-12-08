# Elastic agent capacity

Agents need memory more than anything: every Claude Code session holds a few hundred MB, and a machine running too
many of them ends up in swap. When you rent machines for agents (a cloud VM per batch of sessions, a box you pause at
night), Fleetlayer gives the session that runs your machines what it needs to add one when the fleet is full and take
one away when it's idle, without losing anyone's work:

- each node says how many sessions it takes, and how much swap is too much (`capacity:` in its node.yaml);
- a start onto a full node is refused, naming nodes with room;
- **node full** and **node idle** events tell the session that runs your machines when to add or remove one;
- **`fleetlayer node drain`** empties a node before it's paused or stopped: each session pushes its work and hands
  itself off to a node with room;
- sessions that were refused for room hear when a node has room for them.

Fleetlayer decides nothing about money: it never creates or deletes a machine. Your provisioning session (or you)
does, on the events, under rules you write.

## 1. Give every node its limits

In each node's `node.yaml` (all off unless set; restart the node after changing them):

```yaml
capacity:
  max_sessions: 30          # at most this many sessions on this node
  memory_pressure: critical # no new session while its memory pressure is this or worse (warn or critical)
  max_swap_rate: 20M        # ...or while it swaps out more than this a second, over the last minute
  idle_after: 30m           # say "node idle" once nothing on it has worked for this long
```

`memory_pressure` and `max_swap_rate` read the machine's figures from the [capacity plugin](../plugins/capacity.md), so run
it on one node of each machine. A start, resume or handoff onto a full node is refused before anything is asked, from
anywhere, with the nodes that have room ([Keep a machine out of swap](day-to-day.md#keep-a-machine-out-of-swap-a-cap-and-a-memory-floor)
has the full refusal). A machine your provisioner creates gets the same `capacity:` in the node.yaml its cloud-init
writes.

## 2. Hear when to add and remove machines

The control plane looks at every linked node every 30 seconds and publishes on the `capacity` channel, with the
node's name as the subject:

| Kind | When | Body |
|---|---|---|
| `node.full` | a node with limits fills up (`state: full`, with `why`), and has room again (`state: room`) | `{node, state, why, sessions, maxSessions, swapUsed}` |
| `node.idle` | nothing on a node with `idle_after` has been working or waiting on a person for that long (`state: idle`), and then something is (`state: busy`) | `{node, state, since, sessions, drained}` / `{node, state, sessions, busy}` |
| `node.drain` | someone drained a node (`state: draining`, with `by` and `reason`) or undid it (`undrained`) | `{node, state, by, reason}` |

Each comes once when it starts and once when it ends. The first look after the control plane restarts only learns
where things stand. Subscribe the session that runs your machines, starting it if it isn't running:

```sh
fleetlayer subscribe capacity --start --cwd ~/infra
```

Its instructions say what to do, for example: "On `node.full` for every node of a pool, create one more machine (at
most 4). On `node.idle` for a rented machine, drain it, then pause it once it's empty. Never pause a node that holds a
lease or has a session waiting on someone." The control plane publishes these events itself, so they need no grant;
the `/healthz` check fails when it has stopped looking for five minutes. Machines rented by the
[machines plugin](../plugins/machines.md) can be paused when idle by the plugin itself (`idle: { pause_after:
node.idle }` in their profile, or `lease.idle` for machines that are lease kinds), timed against the provider's
billed hour.

## 3. Drain a node before it goes

```sh
fleetlayer node drain build-3 --why "pausing for the night"
```

This marks the node drained, so nothing new starts on it (a start is refused with who drained it, since when and how
to undo it), and sends each of its sessions a message from you: finish the step it's on, commit and push, then hand
itself off to a node with room (named for each, spread so no node goes past its cap) and close, or just close if its
work is done. It then waits (30 minutes, `--wait 2h`, or `--wait 0` to ask and return) and reports:

```text
build-3 is drained: it starts nothing new until `fleetlayer node drain --undo build-3`.
Nodes with room: server (12 of 40 sessions), build-1 (3 of 30 sessions).
  asked api (to server)
  asked docs (to build-1)
  asked review (to server)
Moved: api (moved to api@server), docs (moved to docs@build-1).
Closed: review.
```

A session that's waiting on its person, or in the middle of something that can't stop, says why in its reply instead,
and is listed under "Still there". Answer it, or close it yourself: `fleetlayer session close <tab>@<node>` keeps its
session ID, and `fleetlayer session resume <session-id> --on <node>` brings it back anywhere.

- `--to server,build-1` hands off only to those nodes.
- `--only api,docs` or `--only project:Website` (a [project](project-groups.md)'s sessions) moves just those sessions and
  leaves the node open: nothing is refused there, and its other sessions stay. Use it when some work can only run on
  that machine (a checkout that exists nowhere else) while the rest moves to a box with room.
- `fleetlayer node drain --undo build-3` lets it take sessions again.
- With `--json` (`drained` is false with `--only`): `{node, drained, sessions: [{sessionId, tab, to, outcome, error}]}`, `outcome` being `moved to
  <tab>@<node>`, `closed` or `still there`.

A plugin that runs your machines drains one itself before pausing it, with `_fleetlayer.dev/node/drain` (the grant
`node.drain` in its node.yaml entry, and a rule giving `plugin:<name>@<its node>` `close` on the machines' sessions):
the same loop and report, in one call ([protocol](../protocol.md)).

Who may drain: any session or shell on the node itself; anyone else needs `close` on that node's sessions
(`-@<node>`) in the [access policy](../access-control.md). A drain stays across restarts of the node and the control
control plane, until it's undone.

## 4. When room turns up

A session refused because its node was full is remembered for an hour. When a node with room appears (a new machine
joins, or a full one has room again), it gets one message from "Fleetlayer's capacity check" naming the nodes with room
now, so it can start, resume or hand off there. It isn't started for it: whether it still needs to is the session's
call.
