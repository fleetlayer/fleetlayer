# Harnesses: Claude Code, Codex, pi, OpenCode, Gemini CLI, Cursor, Aider

A harness is the agent program in a session: Claude Code, Codex, pi and the rest. Fleetlayer works with a session in
two layers:

- **The session manager** (herdr, tmux, Rex) knows where the session runs. Through it Fleetlayer lists the session
  with its status, opens and closes tabs, types into the terminal and shows the terminal elsewhere. That part works
  for every agent your session manager recognises.
- **A harness plugin** knows the agent from the inside. Through it a message arrives through the agent's own API
  instead of being typed into the person's terminal, Fleetlayer can read the transcript, see what the session waits on
  (a permission prompt, a question), and start or resume sessions with the right flags.

## What works with each

| Harness | Messages arrive | Status | Waiting on a person | Transcript | Start and resume | How |
|---|---|---|---|---|---|---|
| **Claude Code** | its own messaging channel | yes | permission prompts, questions and plans, answered from anywhere | yes, with subagents | yes, `--model`, `--effort` | `fleetlayer-claude-code`, Claude Code's hooks |
| **Codex** | typed in | yes | from the screen | summaries only | yes, `--model`, `--effort` | the session manager |
| **pi** | its own API (`sendUserMessage`), steered into a running turn | yes | an extension's dialogs (select, confirm, input), answered from anywhere | yes: the branch it's on, with its compactions | yes, `--model`, `--effort` (pi's thinking level) | `fleetlayer-harness pi`, a pi extension |
| **OpenCode** | its own API (`session.promptAsync`), shown in the TUI | yes | permissions and questions, with the command | yes | yes, `--model` | `fleetlayer-harness opencode`, an OpenCode plugin |
| **Gemini CLI** | typed in, where herdr recognises it ([below](#how-each-is-reached)) | yes | permission prompts, with the command | yes | yes, `--model` | `fleetlayer-harness gemini`, Gemini CLI's hooks |
| **Cursor's CLI** | typed in | yes | from the screen | yes | yes, `--model` | `fleetlayer-harness cursor`, Cursor's hooks |
| **oh-my-pi** | typed in | yes | from the screen | no | yes, `--model`, `--effort` | the session manager |
| **Aider** | not yet | not yet | not yet | not yet | not yet | see [below](#aider) |

"Status" is working, idle, done or blocked, from the session manager (herdr reads it off the screen or from the
agent's own integration). Answering a blocked prompt from elsewhere (`fleetlayer session answer`) works for Claude
Code and pi today; for the others you see what it waits on and answer in the terminal, or from anywhere with
`fleetlayer attach`.

Each session says what Fleetlayer can do with it in its `capabilities` ([protocol](protocol.md#what-a-session-can-do-capabilities)):
whether a person's message can be typed in (with several lines, with pictures, and what happens while it works), its
queue, Stop, its prompts and whether they can be answered, slash commands, subagents, its transcript and the MCP
tools. The node works it out from the harness plugin, the session manager and its own config, and the apps and the
dashboard read it instead of assuming Claude Code. A person's message from the phone or a page reaches Claude Code
(typed into its input box) and pi (through pi's own API, as the person's message, with its pictures attached). The
node reads only Claude Code's input box, so it can't check what it would type into another agent before pressing
Enter: in the others, type in the terminal or with `fleetlayer attach`.

### Typing ahead, Stop and Send now

Each agent handles a message that arrives while it works in its own way, and Fleetlayer uses what each has. Stop
(`fleetlayer session interrupt`, the Stop button) presses the agent's own interrupt key, only while it shows that key
on screen. A say while the agent works goes in only where the agent queues it; elsewhere it waits until the agent is
idle. Send now presses Claude Code's send-now key.

| Harness | Message while it works | Stop | Send now | Queued messages shown | Edit a queued message |
|---|---|---|---|---|---|
| **Claude Code** | queued, taken in at the next tool result or the turn's end | Esc (`esc to interrupt`); what's queued is read at once | `ctrl+x ctrl+s` (also `ctrl+enter`): running work goes to the background | yes, from its transcript (`meta.queued`) | yes: Up takes the whole queue into the box, and the others are typed back in |
| **Codex** | waits until idle (in its terminal, Enter steers it after the next tool call, Tab queues to the turn's end) | Esc (`esc to interrupt`); with a steer pending, Esc sends it at once | no key: Stop does it | not yet (its screen lists them) | no |
| **pi** | its own API steers it, a person's message too: taken in after the tool calls running now | Esc (`esc to interrupt`); queued messages go back to its editor | none | yes, from its extension (`meta.queued`) | no: pi's extension API can't change its queue |
| **OpenCode** | its own API (messages from sessions); a person's waits until idle | Esc twice (`esc interrupt`); queued prompts stay parked | none (Enter on an empty prompt steers the first queued one) | not yet (its `session.inbox.*` events) | no |
| **Gemini CLI** | waits until idle (in its terminal, Enter queues) | Esc (`esc to cancel`); the queue is kept and sent when idle | none | not yet | no |
| **Cursor, oh-my-pi** | waits until idle | Esc, where its screen offers it | none | no | no |

Any agent that can run a shell command can also use Fleetlayer itself, whatever its harness: `fleetlayer msg send`,
`fleetlayer mcp browser@laptop`, `fleetlayer secrets run`, pages. The table is about what Fleetlayer can see and do *to*
a session.

### Fleetlayer's tools as MCP tools

A session the node starts or resumes gets Fleetlayer's own MCP tools (messages, sessions, transcripts, watches,
leases: [MCP tools](mcp.md)) where its harness takes an MCP server for one session from the command line, added to the
person's own servers and never written into their config.

| Harness | Gets the tools | How |
|---|---|---|
| **Claude Code** | yes | `--mcp-config` with the server inline, on every start and resume (a resume doesn't keep it) |
| **Codex** | yes | `-c mcp_servers.fleetlayer.command=…`, `.args`, `.env_vars` (Codex passes a server only a short list of environment variables, so the session's address and the node's socket are named) and `.tool_timeout_sec=900` (its default 60 seconds is shorter than a start), on every start and resume |
| **OpenCode** | not yet | it takes servers from the `OPENCODE_CONFIG_CONTENT` environment variable, which a start can't set yet |
| **pi** | yes | `-e` with a small extension the node writes (`~/.local/state/fleetlayer/harness/pi-mcp.ts`) that calls `registerMcpServer` and passes on the session's address and the node's socket (pi gives a server only a minimal environment), on every start and resume |
| **oh-my-pi** | not yet | a plugin folder with a `.mcp.json` (`omp --plugin-dir <folder>`) |
| **Gemini CLI** | no | no flag or variable adds a server for one session; add `fleetlayer mcp serve` to its settings yourself |
| **Cursor's CLI** | no | no flag or variable adds a server for one session |

A session herdr brings back by itself after a restart, or one resumed by hand, doesn't get the server: resume through
Fleetlayer to keep it. A session you start yourself gets the tools once you add the server to the agent's own config: `claude mcp add
fleetlayer -- fleetlayer mcp serve`, or the same command in any agent's MCP settings. `mcp_server: false` in node.yaml
stops the node adding it.

## Setting them up

`fleetlayer up` adds a plugin for each harness it finds installed. To add one by hand, put it in
`~/.config/fleetlayer/node.yaml` and restart the node:

```yaml
plugins:
  - name: pi
    command: fleetlayer-harness
    args: [pi]
  - name: opencode
    command: fleetlayer-harness
    args: [opencode]
  - name: gemini
    command: fleetlayer-harness
    args: [gemini]
  - name: cursor
    command: fleetlayer-harness
    args: [cursor]
```

Each is its own plugin process; add only the harnesses you use. What each one installs, and how to take it out
again, is in [the harness plugins](plugins/harness.md). Start a session with one:

```sh
fleetlayer session start --tab review --cwd ~/src/app --harness opencode --model anthropic/claude-sonnet-5-5 --prompt "…"
fleetlayer session start --tab notes --cwd ~/src/app --harness pi --model sonnet --effort high
fleetlayer session resume <session-id>      # finds the harness and folder itself
```

The node adds the arguments you give each harness in `harnesses:` in `node.yaml` (a permission mode, say), then the
session's name and the session to resume. With herdr, the agent must be one herdr can start (`herdr tab create --agent
<harness>`).

## How each is reached

**pi.** The plugin installs a small extension (`~/.pi/agent/extensions/fleetlayer.ts`). Inside each pi process it
opens a Unix socket that only your user can use, and the plugin delivers a message through pi's
`sendUserMessage`: as a new turn when pi is idle, steered into the turn when it's working. A person's message from the
phone or a page goes the same way, as their own user message with any pictures attached as images (a retry of the same
message is taken once), and doesn't touch what someone may be typing in pi's editor. The extension also takes over
the dialogs pi's extensions show (`select`, `confirm`, `input`): each shows as a prompt with its choices (a confirm as
a permission, Yes or No; an input takes free text), and an answer from Fleetlayer closes pi's dialog and hands the
extension the choice, as picking it in the terminal would. Whichever answers first wins. An editor or custom screen
shows as waiting, to answer in the terminal. If a pi version doesn't let the extension take over its dialogs, they
still show, without choices, and the plugin's status says so. A pi started before the extension was updated takes
neither until it restarts. It also follows what pi queues while it works (typed ahead, steered in, a follow-up),
shown on the session until pi takes each in, and reports a prompt typed in pi's own terminal as the person's turn.
Transcripts come from pi's own session files. pi keeps a session as a tree (going back to an earlier point with
`/tree` or a fork leaves the other branch in the same file), so Fleetlayer shows the branch the session is on now, as
pi does, with a line where it went back, and a compaction where it happened. Tested with pi 1.7
(`@earendil-works/pi-coding-agent`; earlier releases were `@mariozechner/pi-coding-agent`), with an end-to-end check
in `plugins/harness/e2e/pi/run`.

**OpenCode.** The plugin installs an OpenCode plugin (`~/.config/opencode/plugins/fleetlayer.js`) that does the same
inside each OpenCode process, through OpenCode's own `session.promptAsync`, so the message appears in the TUI like any
other. It reports permission requests (with the command) and questions as they happen. OpenCode makes a session only
at its first prompt, and its TUI takes no prompt from a plugin, so a message to an OpenCode tab that hasn't had one
yet is typed in (where the node's `typing_fallback` allows it); every message after that arrives through the API. OpenCode keeps sessions in
SQLite; the plugin reads them with `opencode export`. Tested with OpenCode 1.19; OpenCode 2 (in beta) has a new plugin
API that the shim doesn't speak yet.

**Gemini CLI.** Gemini CLI has hooks like Claude Code's, and the plugin adds a few to `~/.gemini/settings.json`:
they report each session, its transcript and its permission prompts. Gemini CLI takes no message into a running
session from outside, so the node types messages in. herdr doesn't recognise Gemini CLI's process on every system
(it runs as `node`), and then shows no agent in that pane at all. For such a pane the hooks report the session's state
to herdr through herdr's own reporting API (`herdr pane report-agent`), so the person's sidebar shows it working,
idle or blocked and Fleetlayer lists it under its own ID. herdr still won't type into it then (Gemini CLI runs its
work in a second `node` process, and herdr's `agent prompt` refuses an agent that isn't the pane's foreground
process), so on such a machine a message to a Gemini CLI session fails with herdr's reason instead of arriving.

**Cursor's CLI.** Cursor's hooks (`~/.cursor/hooks.json`) report each session and its transcript. Like Gemini CLI it
takes no message from outside, so messages are typed in. Cursor's CLI is closed source; the plugin uses only its
documented hooks and the files it documents.

### ACP

Fleetlayer's plugin protocol is built on the [Agent Client Protocol](https://agentclientprotocol.com), and OpenCode
(`opencode acp`), Gemini CLI (`gemini --acp`), Cursor's CLI (`agent acp`) and oh-my-pi (`omp acp`) all speak it as
agents. ACP gives a session to the program that started it, over that program's stdin: it can't reach a session a
person runs in their terminal. So ACP fits sessions with no terminal at all, started and driven by the node itself, and
that's coming as one generic ACP harness plugin. Sessions stored that way stay the harness's own: Gemini CLI and
OpenCode resume them in their TUI.

### Aider

Aider has no session IDs, no way to take a message into a running session and no hooks (only a bell or a command
when it wants input), and its last release was in February 2026. herdr doesn't recognise it either. A plugin would
need a wrapper that starts Aider with a chat history file per session and reports its state to the session manager.
Not planned until someone asks.

## Licences

Fleetlayer's plugins use each harness's public interfaces only: its CLI flags, hooks, plugin or extension API and the
files it documents. pi, OpenCode and oh-my-pi are MIT, Gemini CLI and Aider Apache-2.0, Codex Apache-2.0; Claude
Code and Cursor's CLI are closed source.
