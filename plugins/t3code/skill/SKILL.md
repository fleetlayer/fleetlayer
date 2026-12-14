---
name: fleetlayer-t3code
description: Work as an agent in a T3 Code thread on a Fleetlayer machine, or set up Fleetlayer's T3 Code plugin for the person. Use when T3CODE_THREAD_ID is set in your environment (T3 Code runs you), when the person asks to put their T3 Code threads in the fleet, or when a session start with --manager t3code is refused.
---

# T3 Code and the fleet

T3 Code runs agents in threads, one per task, inside projects. Fleetlayer's T3 Code plugin (`fleetlayer-t3code`) puts
each thread that isn't settled in the fleet. T3 Code stays in charge: the plugin lists the threads, sends them
messages, starts Claude Code threads, interrupts and settles them, and the person keeps working in T3 Code's apps.

## When T3 Code runs you

`T3CODE_THREAD_ID` in your environment means you run in a T3 Code thread. On a machine whose node has the plugin:

- **Your name in the fleet** is your thread's title, or the name the session was started with. `fleetlayer me` shows
  it. A Claude Code thread goes by Claude Code's own session ID.
- **Messages to you** arrive as messages in your thread. Answer the sender with `fleetlayer msg send --to <sender> "…"`.
- **Approvals** you ask for are answered in T3 Code's apps, not from the fleet. You show as `blocked` meanwhile.
- **Fleetlayer's tools** reach you only if your agent's own settings name the `fleetlayer` MCP server: T3 Code doesn't
  pass on the node's.

## Starting a thread

`fleetlayer session start --manager t3code --harness claude --tab <name> --cwd <folder> --prompt "<first message>"`.
T3 Code starts a thread with its first message, so `--prompt` is required. The thread runs in the T3 Code project for
the folder (made if T3 Code has none), in T3 Code's own default mode for new threads, on T3 Code's accounts. Only
Claude Code starts from the fleet for now; start other agents in T3 Code. A model in node.yaml's arguments
(`--model <id>`) is used. A permission mode, the tab's name and the MCP config are the node's for a terminal and go
unused. Any other argument refuses the start, naming it.

Closing a session settles its thread: it leaves the fleet and stays in T3 Code's history.

## Setting it up

`fleetlayer up --add t3code`, on a machine where T3 Code (the desktop app or `t3 serve`) runs as the same Unix user as
the node. The plugin signs itself in with a one-time pairing code it makes with `t3 auth pairing create`: nothing for
the person to click. `access: approval-required` in its config caps what threads started from the fleet may do.
Details: https://fleetlayer.ai/docs/plugins/t3code/
