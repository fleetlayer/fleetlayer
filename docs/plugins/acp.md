# ACP agents with no terminal

Any agent that speaks the [Agent Client Protocol](https://agentclientprotocol.com) over stdio (the Antigravity CLI, Gemini CLI, Zed's
claude-code-acp, codex-acp, goose, OpenCode) can run as a Fleetlayer session with no terminal at all: started by the
node, driven from the dashboard, the phone app and other sessions, with its permission prompts answered from wherever
you are. It's a choice you make per start or per machine; sessions in herdr, tmux or Rex stay exactly as they are.

The trade-off: such a session has no terminal, so nothing outside Fleetlayer can reach it. You watch and steer it
through Fleetlayer's dashboard, phone app and commands, not through the agent's own interface. In a terminal,
`fleetlayer attach <session>` opens it as a chat: its conversation as it happens, a line to type messages into (sent
as messages from you), its prompts with numbered options, and `/pick <n>`, `/stop`, `/now` and `/quit`.

## Set it up

Add the plugin to the node's `node.yaml` and name each agent it runs:

```yaml
plugins:
  - name: acp
    command: fleetlayer-acp
    config:
      agents:
        agy-acp: { program: agy, args: [acp] }
        gemini-acp: { program: gemini, args: [--experimental-acp] }
        codex-acp: { program: codex-acp }
        claude-acp: { program: claude-code-acp, mode: default }
```

Each name is a harness to start sessions with: `program`, its `args`, and `env` for variables the agent needs.
`mode`, when set, is a session mode the agent offers that every session
of it starts in (the agent's own default otherwise). Then restart the node (`fleetlayer-node install` again): it sets up
the agent host, below, as a user service.

Sign each agent in once, in a terminal, the way it normally signs in: the host doesn't sign agents in.

## Use it

```sh
fleetlayer session start --tab review --cwd ~/code/app --harness gemini-acp --prompt "Review the open PR"
```

No tab opens. The session is listed with the others (`fleetlayer sessions`), and:

- **Messages** reach it from other sessions and from you, as with any session. One sent while it works waits in its
  queue and goes in as its next turn; you can take your own back out of the queue.
- **Its permission prompts** show on the dashboard and the phone, with the agent's own choices (allow once, always,
  reject), and are answered from there or with `fleetlayer session answer`, under the same access rules as any
  session's prompts. Nothing is approved for you: with no terminal, an unanswered prompt waits, and you're told the way
  you are for any session waiting on you.
- **Stop** (`fleetlayer session interrupt`) ends its turn; **Send now** stops the turn and sends what's queued.
- **Its conversation** is on its session page in the dashboard and in the phone app, and `fleetlayer transcript` reads
  it like any other.
- **Close** it with `fleetlayer session close`, and **resume** it by its ID (`fleetlayer session resume <id>`) where the
  agent can load a session again (`loadSession`).

A start with `--model` or `--effort` is refused for these sessions, saying so: give the agent's own arguments in
`node.yaml`.

## The agent host

The agents run in a small host, `fleetlayer-acp serve`, a user service of its own (a LaunchAgent on a Mac, a systemd
user service on Linux, which `fleetlayer-node install` and the node set up when the plugin is configured, and remove
when it isn't). It outlives the node: a node restart, such as an update, cuts no agent's turn; the plugin reconnects.

- It runs as the node's own Unix user, with no rights its agents don't have, and answers only on its socket (`0600` in a
  `0700` folder under `~/.local/state/fleetlayer/acp`).
- It writes each session's conversation as it happens, in that folder, and keeps the agents' logs there.
- After the host itself restarts (a reboot, a new version), it loads each live session again where the agent supports
  it, and the session carries on idle: a reload never sends a prompt or resumes a turn by itself (a turn the restart
  cut short is noted in the transcript). One whose agent can't load sessions ends.
- It moves to a new version only when no turn runs and no prompt waits. If that hasn't happened after a day, the node
  says so in its status, with both versions, so you restart the host when it suits you
  (`systemctl --user restart fleetlayer-acp`, or `launchctl kickstart -k gui/$(id -u)/dev.fleetlayer.acp`).
- The node's health turns red while the host can't be reached, and its status shows the host's version, how many agents
  run, and when it last started one.

Agents are refused unless they speak ACP version 1, with a message naming both versions.

## What's sent to the agent

Only standard ACP: `initialize` (declaring no file system and no terminal, so the agent uses its own tools and asks
its own permission for them), `session/new` or `session/load` with the session's folder and Fleetlayer's MCP server in
ACP's own `mcpServers` (so the agent's settings are never changed), `session/prompt`, `session/cancel`,
`session/set_mode`, and answers to `session/request_permission`.
