# Writing a harness integration

A **harness** is an agent program: Claude Code, Codex, pi, OpenCode, Gemini CLI, Cursor's CLI. Fleetlayer reaches each
one through a plugin that knows it from the inside: how to hand it a message so it knows who sent it, where its
transcripts are, what it's waiting on and how to answer. This guide is for writing one for an agent Fleetlayer doesn't
cover yet, or for improving one that's there. The exact messages are in the [protocol](../protocol.md); this is the
order to build things in, and what each agent we've integrated taught us.

## What the plugin is, and what the node does for it

A plugin is its own program. The node starts it, and they speak JSON-RPC over its standard input and output, on
[ACP](../protocol.md#1-transport-and-lifecycle) with Fleetlayer's extensions. Never anything compiled into the node.
The node keeps the hard parts, so the plugin doesn't have to:

- **Who may do what.** Every message, start and answer is checked against the access policy before the plugin hears
  of it.
- **The words.** The node builds what the agent reads: a message's sender line, the outside-data line on webhook
  content. The plugin passes them through.
- **Order and repeats.** The node drops a message it delivered before, and decides between the plugin's channel and a
  session manager typing it in.

The plugin answers `initialize` with the `harness` role, naming its agent and what it answers
([Initialization and roles](../protocol.md#3-initialization-and-roles)). Fleetlayer's own harness plugins are one
binary, `fleetlayer-harness`, run once per agent (`args: [pi]`); each process speaks for one agent.

## Build it in this order

1. **List sessions and their status** (`session/list`, `session/update`). Each running session with its ID, folder
   and status: working, idle, done, or blocked on a person. If a session manager (herdr, tmux) already shows the
   agent's terminal, also give the address the manager knows it by, so the node joins the two
   ([Sessions](../protocol.md#4-sessions-the-session-manager-role)).
2. **Deliver messages through the agent's own way in** (`_fleetlayer.dev/session/deliver`), and mark those sessions
   `deliverable`. A channel that names the sender beats typing into the terminal. Answer `-32013` ("no channel") when
   this session has no way in now: the node then lets a session manager type it. Answer `-32010` when the session has
   ended. The node never types into an ended session, whose terminal may be a plain shell by now, where typed text
   would run as commands.
3. **Point at transcripts** (`_fleetlayer.dev/harness/transcript`, and `transcripts` with `list: true` in the role),
   so summaries and transcript search work.
4. **Prepare a folder** (`prepare`) when the agent asks a question at start-up that nobody would see (Claude Code's
   folder trust), and say what you added, so the node can take it back if the start fails. **Locate** (`locate`) a
   stored session's folder, so a session resumes by its ID alone.
5. **Blocked prompts and their answers** (`answer: true`): what the agent waits on, with its choices, answered from
   the phone or another session ([Blocked prompts](../protocol.md#blocked-prompts-what-a-session-waits-for-and-answering-it)).
6. **The person's words through the agent's API** (`say: true`), and **Stop** (`interrupt`) and **Send now**
   (`send_now`) without pressing keys, where the agent has an API for them.
7. **Fleetlayer's own MCP tools** for each session (`create`), if the agent can be given an MCP server for one session
   without changing the person's config.
8. **Say when a session needs a restart** (`meta.restartNeeded`, in words): a newer version of the agent installed
   than the one the session runs, for example. The dashboard and the phone mark such sessions, and `fleetlayer session
   restart --needed` rolls through them ([the protocol](../protocol.md#1-transport-and-lifecycle) has the details).

Say what the agent can do in the role's `capabilities`. The node turns it into each session's
[capabilities](../protocol.md#what-a-session-can-do-capabilities), which the dashboard and the phone app read instead
of assuming Claude Code. An app built for one harness breaks on the others; one built on capabilities doesn't.

Name the agent's slash commands that act at once with no arguments and open nothing in its terminal (`commandList`:
`/compact`, `/clear`): those are the ones the apps offer in a menu and callers may type. Leave out any that opens a
menu or a dialog, which would leave the session at a screen nobody sees. Report each session's model in its `model`
(`{name, id?, value?}`), at its start and when it changes, so the apps show it and count sessions by model.

## What each agent taught us

### Codex

- **It runs its agent in a per-user daemon.** A plain `codex` terminal is a client of an app-server daemon
  (`$CODEX_HOME/app-server-control/app-server-control.sock`, WebSocket JSON-RPC over a Unix socket), so a second
  client can follow and drive the person's threads: `thread/resume` to subscribe, `turn/steer` and
  `turn/interrupt`. A fresh thread can't be resumed until it has a rollout, which naming it writes.
- **Approvals go to every client, and the first answer wins.** Never answer a request you don't understand (a token
  refresh, say).
- **Any `-c` flag other than `features.*` runs the terminal embedded**, where nothing else can reach it. So give a
  thread an MCP server by making it through the daemon (`thread/start` with `config.mcp_servers`), then open it with
  `codex resume <id>`.
- **Open a thread the daemon holds with `--remote unix://`** (`codex resume <id> --remote unix://`). Without it the
  TUI checks the daemon's socket only briefly; when the daemon is slow to answer (busy starting other threads) or is
  another version, it quietly runs an embedded server, which can't write the daemon's thread ("thread-store conflict
  ... already has an active writer"). The tab then says "This conversation is open in another app" and takes no
  input. With `--remote`, a TUI that can't connect says so and exits.
- **The daemon keeps a thread's MCP servers only while it runs**: they aren't in the rollout. To add one to a resumed
  thread, send `thread/resume` with `config.mcp_servers` before the terminal's `codex resume <id>`. An MCP server that
  never answers `initialize` makes that resume hang.
- **The daemon starts MCP servers and hooks without the terminal's environment**, so name the session in the server's
  config, not in a variable.
- **Subagents are threads of their own** (`spawn_agent`): a child rollout whose first line names `parent_thread_id`,
  loaded in the daemon beside the person's threads, with short-lived title threads too. A client that lists every
  loaded thread shows them all as sessions; tell them apart. Their IDs are UUIDs, so code that expects hex-only agent
  IDs (Claude Code's) drops them.
- **Two queues.** The daemon keeps one per thread that any client can read and change. The terminal keeps the
  messages typed with Tab to itself, out of anyone's reach.
- **Start the daemon outside the node's service.** systemd ends a service's whole cgroup when it stops, so a daemon
  the plugin starts would end with every restart of the node. Each Codex terminal then stops on "Automatic reconnect
  failed". Where the node is a systemd user service, the plugin starts the daemon in a user scope of its own
  (`systemd-run --user --scope`), as tmux's plugin does for tmux's server.
- **WebSocket clients:** a writer task notices a closed connection only on its next send; watch the reader's end too,
  or you keep calling a daemon that's gone.

### pi

- **Its session file is a tree.** Every entry names its parent, and `/tree` and forks leave abandoned branches in the
  same file. Read the session as the path from the last entry back to the root, never top to bottom.
- **An extension can register an MCP server for one session** (`registerMcpServer`), and dialogs (select, confirm,
  input) can be answered from outside through the extension. pi starts such a server with only a minimal
  environment, so pass what it needs (Fleetlayer's session address and socket) in the server's `env`.

### OpenCode

- **A plugin can answer permission prompts** with its client's
  `postSessionIdPermissionsPermissionId({path: {id, permissionID}, body: {response: "once" | "always" | "reject"}})`,
  but has nothing for its questions, and the terminal runs no server a plugin could call (`serverUrl` is in-process).
  Send messages with the plugin's own `client.session.promptAsync`.
- **It has no queue events.** A message sent while a session works becomes a user message at once, and the next turn
  takes every waiting one together. Find the queue by keeping the user messages first seen while the session is busy
  (OpenCode sends a message again as it changes, so only a first sighting counts), and drop them when an answer starts
  on one of them or the session goes idle.

### Gemini CLI and Cursor

- **Their hooks report status and prompts**, but neither takes a message or an MCP server for one session from the
  command line. Fleetlayer can't read their input boxes either, so it doesn't type into them: messages don't reach their
  sessions yet ([Typing a message in](../harnesses.md#typing-a-message-in)). Fleetlayer's tools need the person's own
  config.
- **Gemini CLI's queue lives only in its terminal**, and herdr doesn't recognise its process on every system (it runs
  as `node`); its hook reports the pane to herdr itself.

## With a session manager

Most agents run in a terminal that a session manager (herdr, tmux) shows. A few things we learned with herdr apply to
any of them:

- **A new agent starts without your usual flags.** `herdr tab create --agent claude` runs plain `claude`; herdr's resume
  flags apply only to resumes. Pass them after `--`.
- **A multi-line first prompt breaks the command line.** Start the agent with no prompt, wait for it to take input,
  then type the prompt (`herdr agent prompt <pane> "<text>"` keeps newlines in one turn). A message from another node
  always has several lines.
- **A readiness wait can time out with the agent ready.** Check the manager's own view of the pane before closing the
  tab, and accept only the same agent waiting for input.
- **Know which version you're talking to.** A stock herdr refuses an event subscription that names event types it
  doesn't know, and the whole request fails: fall back to the types it does know.

## Testing without an account

pi and OpenCode take an OpenAI-compatible provider in their config (`~/.pi/agent/models.json`, `provider` in
`opencode.json`), and Gemini CLI follows `GOOGLE_GEMINI_BASE_URL` with `GEMINI_API_KEY`. So a small fake model server
drives all three through real turns, tool calls and permission prompts:
[`plugins/harness/e2e/fake-model.py`](https://github.com/fleetlayer/fleetlayer/blob/main/plugins/harness/e2e/fake-model.py)
answers "pong: <text>", asks for a shell command on `RUN: <command>` (so the agent shows a permission prompt), waits on
`SLOW` (so a test can deliver to a working session), and spawns a Codex subagent on `SPAWN: <task>`. Don't let it
answer a tool call to a request that offers no tools (pi's compaction summary), or that fails. Cursor has no such
switch: it needs a signed-in account.

Run these tests under a Unix user of their own, never with your real home folder. A test that only sets `HOME` still
reaches the real agent's daemon, sockets and service, which belong to the account.
