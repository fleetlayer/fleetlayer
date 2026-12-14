# fleetlayer-t3code

The session manager plugin for [T3 Code](https://t3.codes), the agent GUI. Keep working in T3 Code as you do now. The
threads it runs (Claude Code, Codex and its other agents) join your fleet with their status. Any session can message
them by name, and you can start, interrupt and settle them from anywhere.

It talks to the running T3 Code server through the `/mcp` endpoint T3 Code offers outside agents, and never takes a
thread over.

## Setup

Run T3 Code as usual: the desktop app, or `t3 serve` on a machine with no screen. `fleetlayer up` adds the plugin when
T3 Code has run on the computer for your user. On a computer set up before that, `fleetlayer up --add t3code` adds it
(or [add it by hand](#adding-it-by-hand)).

The plugin finds T3 Code through the `server-runtime.json` file T3 Code writes in its home folder (`~/.t3`, or
`$T3CODE_HOME`) when it starts, so the node must run as the same Unix user as T3 Code. With T3 Code closed, the plugin
lists no sessions and isn't counted as failing. It picks the threads up again when T3 Code starts.

### Signing in

The plugin signs itself in to T3 Code the way T3 Code lets any outside agent in: it makes a one-time pairing code with
`t3 auth pairing create` (the `t3` on your `PATH`, else the running T3 Code's own), as your user, and trades it for a sign-in. There's nothing to click. The sign-in lasts 30
days and the plugin renews it before then. It's kept in `token.json` in the plugin's state folder, readable only by your
user.

By default the sign-in may start threads in any of T3 Code's modes, up to Full access, the mode T3 Code gives new
threads. Set `access: approval-required` to cap it: threads started from the fleet then always ask before they act.
Either way, a thread starts in T3 Code's own default mode for new threads.

## What it does

- **Sessions.** Each thread in T3 Code that isn't settled is a session, named after the thread's title. A thread you
  start from the fleet keeps the name you gave it, whatever title T3 Code gives it later. The plugin keeps those names
  in `names.json` in its state folder, so they survive a restart. Subagent threads aren't listed: their parent is.
- **Claude Code threads.** A thread whose agent is Claude Code goes by Claude Code's own session ID. T3 Code runs
  Claude Code only during a turn: the plugin reads the ID from the process while it runs, and keeps it in
  `claude-sessions.json` for the turns after. The Claude Code plugin leaves these sessions to this one, so each shows
  once. A message through Claude Code's own channel would be lost when T3 Code ends the process after the turn.
- **Status.** `working` while a turn runs, `blocked` when the thread waits on you (an approval or a question), `done`
  when a turn has finished and nobody has settled it, and `idle` otherwise. The plugin reads T3 Code's threads every 2
  seconds while one runs or waits on you, every 5 seconds when all is quiet, and every 15 seconds while T3 Code isn't
  running.
- **Messages.** Sent the way T3 Code's own message box sends them: a message to a thread that's busy waits for its
  turn to end. It shows in the thread, marked by T3 Code as sent through its tools.
- **Starting.** `fleetlayer session start --manager t3code --harness claude --tab <name> --cwd <folder> --prompt
  "<first message>"` starts a Claude Code thread in the T3 Code project for that folder. T3 Code makes the project if it
  has none. T3 Code starts a thread with its first message, so a start needs `--prompt`. The thread runs the way T3 Code
  runs one you start there: in its default mode for new threads, on its own accounts. The model is the first one T3
  Code lists for Claude Code, or the one node.yaml's arguments name (`--model <id>`). A permission mode, the tab's name
  and Fleetlayer's MCP server in those arguments are for terminals and go unused. Any other argument refuses the
  start, naming it. Other agents start in T3 Code for now: their own plugins make their threads before T3 Code would
  be asked.
- **Settling and interrupting.** Closing a session settles its thread, as T3 Code's own "done" does. It stops a turn
  that's running first. The thread leaves the fleet and stays in T3 Code's history. Interrupting stops the thread's
  turn.
- **Opening it.** Each session links to its thread in T3 Code's web app.

Approvals stay in T3 Code for now. A thread waiting on an approval shows as `blocked` in the fleet; answer it in T3
Code's apps.

## Health

The plugin reports how it's doing every minute or so. A running T3 Code it can't sign in to or read shows the plugin as
failing, with the reason, in `fleetlayer status` and on the dashboard's Overview and Readings pages, and turns the
node's health check red. The rest of the report is in its `plugin.status` reading:

```json
{"plugin": "t3code", "problem": null, "detail": {"t3code": "running", "threads": 3}}
```

## Security

It sees every thread in its user's T3 Code: the project, the folder, the agent, the title and the status. It starts a
thread only when someone starts a session, and sends a message only to deliver one, under the access policy. Its
sign-in is T3 Code's own, scoped to reading and running threads (and, with Full access, the settings and source
control that ceiling needs in T3 Code). It runs `t3 auth pairing create` only to sign in, and never writes T3 Code's
files.

## Adding it by hand

```yaml
plugins:
  - name: t3code
    command: fleetlayer-t3code
    config:
      # All optional.
      t3_home: ~/.t3                  # T3 Code's home folder
      t3: ~/.local/bin/t3             # the t3 command
      access: full-access             # or approval-required
      state_dir: ~/.local/state/fleetlayer/t3code
```
