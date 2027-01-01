# Try a new session manager without switching

A session manager is the app your agents' terminals live in: [herdr](https://herdr.dev), [Rex](../rex.md),
[tmux](../plugins/tmux.md), [herdr-core](../plugins/herdr-core.md), [Orca](../plugins/orca.md), [T3 Code](../plugins/t3code.md), or none at all. Moving to a new one usually means moving
everything at once, and finding out a week later what you miss. With Fleetlayer you don't have to. Each session manager has a plugin, the fleet sees
sessions the same way whichever app holds them, and a session can move from one to another without losing its name,
its messages or who started it.

This guide covers three things:

1. Moving a session from one session manager to another.
2. Running two side by side for a while, so you can try the new one on real work.
3. A team where everyone keeps their own setup and the agents still work together.

It assumes a node linked to a control plane, as in [Start on your laptop](laptop.md). The examples use a laptop
called `laptop` that runs herdr and is trying Rex, and a session called `api`.

## Run both on one machine

Add the second session manager's plugin to the node beside the first. In `~/.config/fleetlayer/node.yaml`:

```yaml
plugins:
  - name: herdr
    command: fleetlayer-herdr
  - name: rex
    command: fleetlayer-rex
    config:
      # On a Mac, Rex.app keeps its CLI inside its server bundle, not on your PATH
      program: "/Users/dana/Library/Application Support/com.superlogical.rex/RexServer/Versions/Current/Rex Server.app/Contents/MacOS/rex"
  - name: claude-code
    command: fleetlayer-claude-code
```

[The Rex plugin's page](../plugins/rex.md), [the tmux plugin's](../plugins/tmux.md), [herdr-core's](../plugins/herdr-core.md)
and [Orca's](../plugins/orca.md)
give their settings.
`fleetlayer up` adds each one it finds on a fresh setup. After editing `node.yaml`, run `fleetlayer-node install`
again, which checks the file and reloads the node's service with it. Then check that both plugins are running:

```sh
fleetlayer status
```

```text
  herdr            running     session_manager
  rex              running     session_manager
  claude-code      running     harness
```

From now on `fleetlayer sessions` lists the agents in both, each under its tab's name. A Rex session is a workspace
and each of its windows a tab, the way herdr's workspaces and tabs are, so a session shows up under the name you see in
the app's sidebar.

## Start new sessions in either

A node opens new sessions in its first session manager that can open them, in the order of `node.yaml`.
`--manager` chooses another (and with Orca, `--chat` opens it in Orca's chat panel: [the Orca plugin](../plugins/orca.md)):

```sh
fleetlayer session start --tab review --cwd ~/src/app --manager rex --prompt "Review the open PR on branch x"
```

It works the same from another machine (`--on laptop`), for a resume, and for a handoff
(`fleetlayer session handoff --to laptop --manager rex --note "…"`). An agent starting a session through the MCP
tools passes `manager` the same way. A name that isn't a session manager that can open sessions on that node is
refused, and the refusal names the ones that can.

## Move a session from one to the other

A session moves by closing it in one app and resuming it in the other. The agent's conversation is stored by its
harness (Claude Code keeps it under `~/.claude/projects`, Codex in its own folder), not by the session manager, so
nothing is lost in between.

1. Find the session's ID:

   ```sh
   fleetlayer sessions --json | jq -r '.[] | select(.tab == "api") | .sessionId'
   ```

2. Let the agent finish its turn, then close its tab:

   ```sh
   fleetlayer session close api@laptop
   ```

   Close it before you resume it. Two copies of one session must never run at once: both would write to the same
   conversation, and messages would reach whichever answered first.

3. Resume it in the other app:

   ```sh
   fleetlayer session resume 3f2a9c1e-5b7d-4e2a-9c61-0d8f3b2a7e14 --manager rex --notify off
   ```

   `--notify off` because you're only reopening it: you don't need to hear when its next turn is done. Without a
   `--prompt` it opens idle, ready for you to type into.

The session comes back under the same tab name (`api@laptop`), with the same session ID. That means the things the
fleet keeps by its ID stay with it: the session that started it is still its parent, the sessions it started are still
its children, its summaries carry on, and agents that message `api@laptop` reach it in Rex. Move it back the same way
with `--manager herdr`.

## Live with both for a while

Nothing else has to change while you try the new app. The fleet lists the sessions in both together:
`fleetlayer fleet`, the [dashboard](../dashboard.md) and the Fleetlayer phone app show herdr's and Rex's sessions
side by side, each with its status, and you answer a blocked one from any of them the same way. The dashboard's
Managers tab (under Sessions) shows how many sessions each app holds on each machine, and its Sessions page filters by one
(`/sessions?manager=rex`).

Messages cross between them too. A session in herdr sends to one in Rex with the same command it uses for any other
session:

```sh
fleetlayer msg send --to review@laptop "The migration is in; please check the API tests"
```

The message travels by the session's address, not by the app it runs in, and for Claude Code it arrives through
Claude Code's own channel either way. Start the next few sessions in the new app with `--manager`, move a long-running
one over when it's a good moment, and keep the rest where they are. When you've decided, put your choice first in
`node.yaml` so it becomes the default, or remove the plugin you're leaving.

## A team with everyone's own setup

The same holds across people. Each person runs a node on their own machine with the plugins for the apps they like:
one uses herdr, another Rex, a third tmux, and a fourth runs Claude Code in plain terminal windows. That last case
needs no session manager at all: the Claude Code plugin finds those sessions on its own and lists them by their session
ID, and messages reach them through Claude Code's channel.

On one control plane, everyone's sessions are in one fleet, and the [access policy](../access-control.md) decides who
reaches what. By default one person's agents don't see or message another person's sessions; you open that up with a
rule. For two people whose agents should be able to talk to each other:

```yaml
allow:
  - who: owned-by:person:dana
    can: [read, message]
    to: ["owned-by:person:sam"]
  - who: owned-by:person:sam
    can: [read, message]
    to: ["owned-by:person:dana"]
```

Dana's review agent in Rex can then tell Sam's deploy agent in tmux that a branch is ready, and Sam's agent can answer,
without either of them changing how they work. `fleetlayer admin acl explain` shows which rule allowed a message, and
[Working with your team](working-with-your-team.md) covers agents the whole team can chat with and sharing one session
with one person.
