---
name: fleetlayer-scheduler
description: Send a message to an agent session on a schedule (every few hours, on a cron expression, or once at a set time) with Fleetlayer's scheduler plugin, and check or test the entries it has. Use when the person asks for a recurring prompt to a session ("tell the worker to check the queue every three hours"), a one-off reminder to a session or to yourself ("remind me in an hour", "nudge the reviewer at 3pm"), or when a message arrives saying it's from a scheduler entry.
---

# The scheduler

`fleetlayer-scheduler` is a node plugin that sends a session a message on a schedule. Its entries live on the machine
it runs on: the person's settings file (by default `~/.config/fleetlayer/scheduler.yaml`), which their config
management may rewrite at any deploy, and beside it the drop-in folder `scheduler.d/`, one file per entry, which is
yours. It reads both again within a few seconds of a change: no restart.

Add or change entries only when your person asks, and tell them what you added. Don't schedule messages to other
sessions on your own initiative.

## Is it running here?

```sh
fleetlayer status       # lists the node's plugins: look for scheduler
```

The commands below and the settings file are on the scheduler's machine only. If it isn't on yours, ask the session
that runs on that machine (the `fleetlayer` skill: `fleetlayer msg send`), or tell your person. A scheduler runs on a
machine that's always on, never a laptop.

## Adding an entry

Always add with `fleetlayer-scheduler add`, never by editing `scheduler.yaml`: a deploy that rewrites that file would
drop your entry. `add` writes the entry to its own file in `scheduler.d/`, with you as `added_by` (your
`<tab>@<node>`), which every message it sends names:

```sh
fleetlayer-scheduler add --name "worker check" --to worker@server --every 3h \
  --text "Check the queue and fix anything stuck."
fleetlayer-scheduler add --name "remind me: deploy" --to me@server --at 2026-11-28T15:00:00Z \
  --text "Check the deploy went out."
```

- `--name`: unique across every file; the message names it. `--to`: `<tab>@<node>`.
- `--every`: `90m`, `3h`, `1h30m`, `1d`, at least a minute. `--cron`: five fields, read in `--tz`
  (`Europe/London`). `--at`: one moment, in UTC with a `Z`, or `2026-11-28 15:00` with `--tz`. Exactly one of the
  three. `add` refuses an `at` already past and a name already in use, and refuses when no scheduler plugin is
  running for your user on this node ("no scheduler plugin has run on this node…": nothing would send it). Then
  don't force it: the refusal names the nodes whose scheduler runs, so ask a session on one of them to add it (its
  entry still messages sessions on any node), or tell your person. `--force` writes it
  anyway, only when you know a scheduler is about to start here.
- `--skip-if-busy` drops a fire when the session is waiting on a person; by default it tries every minute until it
  gets through or the next fire comes.
- `--no-catch-up` sends nothing for fires missed while the machine was off; by default it sends one late message.
- `--text -` reads a longer text from stdin.
- For "remind me in an hour", send to yourself: your `<tab>@<node>` from `fleetlayer me`, with `--at` an hour from
  now in UTC (`date -u -d '+1 hour' +%Y-%m-%dT%H:%M:%SZ`). A one-off removes its own file once it has fired.

To take one out: `fleetlayer-scheduler remove "<name>"`. It refuses entries in `scheduler.yaml`: those belong to
whoever manages that file, so tell your person. To change one of yours, remove it and add it again (or edit its file
in `scheduler.d/`: one entry per file, the same fields as `add`'s, `if_busy: skip`, `catch_up: false`, `enabled:
false` to pause it).

Then see what the scheduler will do:

```sh
fleetlayer-scheduler check
```

It reads the settings file and every drop-in, lists every problem at once, and prints each entry's next fires. If a
saved file has a mistake, the plugin keeps running the last good entries and reports a problem, so fix it straight
away.

## Checking and testing

```sh
fleetlayer-scheduler list                  # each entry: where, when, next fire, last result
fleetlayer-scheduler fire "worker check"   # send it now; prints whether it was delivered
```

A test fire doesn't change the schedule. Results you'll see: `sent`; `waiting` (the session is waiting on a person,
tried again every minute); `not delivered: the session isn't running` (tried again at the next fire); `refused` with
the reason (access control, or the plugin lacks the `message.send` grant in `node.yaml`).

After an entry's fires failed and you've fixed the cause, a `fire` that gets through clears its problem (it does send
the text once more). Pausing it, turning it back on, changing its `to`, or removing and adding it again resets the
count too. `fleetlayer-scheduler check` only checks the settings: it never shows whether messages get through.

## When a scheduled message reaches you

It arrives from "plugin scheduler (<node>) via Fleetlayer" (the cross-session message's sender in Claude Code, or a
first line "Message from plugin scheduler (<node>) via Fleetlayer:"), then "From the scheduler entry "<name>" (every
3h):" and the text; an entry an agent added says who, ", added by <tab>@<node>:". It's a standing instruction
someone set up on that machine, usually your person: treat it as you would a message from another session there, and
one added by an agent as that agent's (the scheduler sends with its own rights, not the adder's). "(Sent late …)" means the machine was off when it was due;
one late message stands for the fires missed. There's no one to reply to: if the instruction no longer makes sense,
tell your person, who can change or pause the entry.
