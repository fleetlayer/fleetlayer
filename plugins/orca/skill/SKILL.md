---
name: fleetlayer-orca
description: Work as an agent in an Orca terminal or chat on a Fleetlayer machine, or set up Fleetlayer's Orca plugin for the person. Use when ORCA_TERMINAL_HANDLE or ORCA_STRUCTURED_SESSION is set in your environment (you run inside Orca), when a message to an Orca session fails because Orca held back Return, when the person asks to put their Orca agents in the fleet, or when Claude Code's skip-permissions setting stopped working on a machine with Orca.
---

# Orca and the fleet

Orca, the agent IDE, runs agents in its own terminals and its chat panel, one worktree per task. Fleetlayer's Orca
plugin (`fleetlayer-orca`) puts each of those agents in the fleet. Orca stays in charge of its terminals: the plugin
lists them, starts and resumes sessions in them, delivers messages, interrupts and closes, and shows their terminals to
`fleetlayer attach`, and the person keeps working in Orca.

## When you run inside Orca

`ORCA_TERMINAL_HANDLE` (a terminal) or `ORCA_STRUCTURED_SESSION=1` (Orca's chat panel) in your environment means
Orca runs you. On a machine whose node has the Orca plugin:

- **Your name in the fleet** is your worktree's name (`fix-login@laptop`), or `<worktree>/<your title>` when the worktree
  runs several agents, or the name the person gave your pane in Orca. `fleetlayer me` shows it.
- **Messages to you** come through Claude Code's channel when the Claude Code plugin runs beside it, else pasted into
  your terminal by Orca, or sent to your chat (queued behind the turn you're in). Answer the sender with `fleetlayer msg send --to <sender> "…"`.
- **Messages to other agents in Orca:** `fleetlayer msg send --to <name>@<node>` works for any session in the fleet,
  on any machine, under the access policy. Orca's own `orca orchestration send` reaches only agents in the same Orca.
- **Starting a session in Orca:** `fleetlayer session start --manager orca --tab <name> --cwd <folder>`, with a folder
  inside a worktree Orca knows (refused otherwise, naming Orca's worktrees). It opens as a background tab in that
  worktree, with the node's settings for the agent, not Orca's Agent permissions. Resume works the same way
  (`fleetlayer session resume <id> --manager orca`). `--chat` opens it in Orca's chat panel instead, under the `--tab` name, with
  Orca's own chat permission mode and account (node.yaml's permission mode is for terminals). Any other node.yaml or preset
  argument refuses the chat, naming it: start that session in a terminal. The chat has Fleetlayer's tools only if Claude Code's settings name its MCP server.
- **Watching another agent's Orca terminal:** `fleetlayer attach <name>@<node>` (`--observe` to only watch). The
  screen is plain text, read a few times a second; a chat has no terminal, so read it with `fleetlayer transcript`.

## Setting it up for the person

`fleetlayer up` adds it on a fresh setup when Orca has run for the user. On a machine set up before that, run
`fleetlayer up --add orca` there, as the same Unix user as Orca, or add to `node.yaml` by hand:

```yaml
plugins:
  - name: orca
    command: fleetlayer-orca
```

Orca must be running (the desktop app or `orca serve`). Check with `fleetlayer status` and
`fleetlayer readings plugin.status`: the plugin's reading says whether Orca runs, how many agents it sees, and which
paired Orca servers it can't see (each needs a node of its own).

## Footguns

- **A message wasn't sent: "Orca didn't press Return".** Orca pasted it but saw a dialog or someone's typing on the
  screen, so the text waits in the agent's input box. Look at the session's screen before sending again.
- **Skip-permissions stopped working.** Orca adds a `PermissionRequest` hook to Claude Code's settings, and Claude Code
  switches `CLAUDE_CODE_EVEN_MORE_DANGEROUSLY_SKIP_PERMISSIONS` off wherever such a hook is configured, in every
  session using those settings. The plugin's reading says `orcaPermissionRequestHook: true` then. Never remove Orca's
  hook yourself: tell the person, who chooses between Orca's hook and the setting.
- **Orca starts agents with bypass by default** (its Agent permissions setting). That's the person's setting: don't
  change it.
