# Codex

The harness plugin for [Codex](https://github.com/openai/codex): Codex's sessions in your fleet with their status,
approvals and questions answered from anywhere, messages as new or steered turns, its queue, its subagents, its
usage, and transcripts in Fleetlayer's shape. It's `fleetlayer-harness codex`, which ships with Fleetlayer. What Codex
can do with Fleetlayer, beside the other harnesses, is in [Harnesses](../harnesses.md).

```yaml
plugins:
  - name: codex
    command: fleetlayer-harness
    args: [codex]
    grants: [reading.publish]   # its accounts' usage as readings (fleetlayer up writes it)
    config:                     # optional
      dir: ~/.codex             # Codex's own folder (default: $CODEX_HOME, else ~/.codex)
      program: codex            # the command that starts Codex's daemon (default: codex)
      install: true             # false takes back the folders it trusted
```

A machine that runs Codex sessions without this plugin names the missing plugin in its health, with the command to
add. The Machines page, the dashboard and the phone app show that too.

## What it installs

Nothing. The plugin is a client of Codex's own app-server daemon.

## How it reaches Codex

It attaches to the app-server daemon of the same Unix user, over its socket
(`$CODEX_HOME/app-server-control/app-server-control.sock`, WebSocket JSON-RPC), and never to a daemon of another
user. Through it, the plugin:

- **follows the loaded threads** (`thread/resume`): their status, model, turns and rollouts. A thread that stops
  working shows as idle only once it has stayed idle for 3 seconds. Codex carries on through a chain of turns, and the
  moment between two of them isn't the end of its work, so a parent isn't told its child is done too early. This
  status wins over the session manager's reading of the pane: herdr can read a Codex turn as done right after its
  first message while the turn still runs. A prompt the pane shows still shows as blocked;
- **reports prompts**: the daemon's server requests, answered only for the approvals and questions the person answers,
  never the others (such as a token refresh);
- **follows the daemon's queue** (`thread/queue/list`, read again on `thread/queue/changed`). Send now takes each item
  out and steers it in, starting a turn with it if the turn ended, and puts it back at the head if neither works;
- **says** through `turn/start` and `turn/steer`;
- **starts** a session's thread (`thread/start` with Fleetlayer's MCP server, `thread/name/set`), starting the daemon
  first when no Codex runs. A resume gives the existing thread the server the same way (`thread/resume` with it in
  the config), since Codex keeps a thread's config only while its daemon runs. Both also set the thread's approval
  policy and sandbox from Codex's own arguments in node.yaml (below).

Where the node runs as a systemd user service, the plugin starts the daemon in a user scope of its own
(`systemd-run --user --scope`), so restarting or updating the node leaves it, and every Codex terminal attached to it,
running. Started inside the node's service, it would end with the service, and each Codex terminal would stop on
"Automatic reconnect failed".

When the daemon goes away, the plugin notices at once and starts a new one for the next start or resume. When
[ai-auth](ai-auth.md) changes Codex's sign-in (it touches
`~/.local/state/fleetlayer/codex-signin-changed`), the plugin restarts the daemon, which reads its sign-in only when it
starts: at once when no thread is working, else once none is, saying so in its status meanwhile.

**Subagents** (child threads spawned with `spawn_agent`) are read from the rollouts, so they're there with no daemon
too: the parent's `CollabAgentToolCall` spawns give each one's task and nickname, and the child's own rollout
(`parent_thread_id` on its first line) gives its transcript and whether its last turn ended. A child thread is never a
session of its own, and an approval it asks for shows on its parent's session. The daemon's short-lived threads (a
title's, `ephemeral`) are left alone.

**A Codex started by hand without the daemon** (`codex`, or `codex resume <id>` in a terminal with no daemon running)
runs its agent inside the TUI, where the daemon never sees it. The plugin still lists it. Such a TUI keeps its rollout
file open while it runs, so every few seconds the plugin looks for rollouts under `$CODEX_HOME/sessions` that one of
the same user's Codex processes holds open (on Linux from `/proc`, on macOS with `lsof`), leaving out the daemon's own.
Each one becomes a session read from its rollout: its folder, its model, and whether a turn is running. The node joins
it to its terminal tab by folder, so the tab gets its transcript, summary and done notice. Messages to it aren't
delivered: nothing outside the TUI can reach its agent, and Fleetlayer can't read Codex's input box to type into it. The session goes when the TUI exits: once three
scans in a row miss it, so one slow or partial `lsof` doesn't split its tab off for a few seconds.

Its accounts' usage is published as `codex.usage` and `codex.tokens` readings
([protocol, readings](../protocol.md#9-readings)), which needs `grants: [reading.publish]` on its entry. Without the
grant the node drops them and the plugin's status says why.

Any process of the same Unix user can reach the daemon's socket, as it can reach Codex's own files: the node's Unix
user is the trust boundary ([concepts](../concepts.md)).

## Which session is calling

Codex runs each command from its daemon, not from the tab, so the tab's environment doesn't reach it. A `fleetlayer`
command a Codex thread runs names its session by `CODEX_THREAD_ID`, which Codex sets for every command. A call to
Fleetlayer's MCP tools, or to a shared tool such as the browser, names it by the thread Codex puts in each call. So
`fleetlayer me`, messages and the browser's tab group all carry the session's name, as they do for Claude Code. When
two threads share one MCP server, a call from one waits while the other's call is still running, so it never goes
out under the other thread's name.

## Transcripts

The plugin keeps a copy of each thread's rollout in `~/.local/state/fleetlayer/harness/codex/transcripts/<session>.jsonl`,
in Fleetlayer's `fleetlayer-jsonl` format: Claude Code's JSONL shape, cut down to user and assistant lines with text,
tool calls and tool results (a result past 16 KB is cut). So `fleetlayer transcript`, transcript search and the
phone's conversation view read Codex as they read every harness. The copy is written again when the rollout is newer.
Search covers the newest 300 sessions.

## Starting and resuming sessions

- **Before a start** (`harness/prepare`), the folder gets a `[projects."<folder>"] trust_level = "trusted"` table at
  the end of `~/.codex/config.toml`, the rest of the file left exactly as it was. A folder whose trust the file
  already sets, `untrusted` included, is left to you. Codex's trust covers a whole Git repository from its root, so
  the plugin refuses `/`, the home folder and any folder above it: start a session in a project's own folder. It also
  refuses a folder another user owns or can write in (a shared folder such as `/tmp`, anything with the sticky bit),
  since Codex would run what they put there.
- Each folder it trusts is recorded in `trusted.json` in its state folder. A start that fails takes that folder's
  entry back if that start added it (never one a running session relies on), and `install: false` takes back every
  entry it added. A folder you had trusted yourself is never touched. To remove one by hand, delete its table.
- **The tab** opens Codex's TUI with `--remote unix://`, so it always joins the daemon's thread and never runs on its
  own. The plugin records which tab each thread it made or resumed is for, in `codex-tabs.json` in its state folder
  (the newest 500), so that after a node restart the thread joins only that tab's pane, even once the tab has closed. The node reads the TUI's input box (`empty` or `draft`) about every 15 seconds, and a close refuses over a
  draft, as it does for Claude Code.
- **Resuming by ID** opens the existing thread through the daemon, as above, however the session first started. A
  long thread can take the plugin a while to list: until it does, the session shows as its tab, and the two become one
  once it's listed.
- **Closing a session** lets go of its thread: the plugin unsubscribes, so Codex's daemon unloads it once nothing else
  holds it (`thread_unload_delay_secs`, a minute by default) and the session leaves the list. A thread still loaded
  five minutes later has another holder, such as a TUI you resumed by hand, and is followed again.

Tested with Codex 0.172, with an end-to-end check in `plugins/harness/e2e/codex/run`.

- **Approvals and sandbox.** The TUI attaches to a thread the daemon already holds, so flags on its command line don't
  change how that thread asks. The plugin sets them on the thread instead, from the harness's `args` in node.yaml:
  `--dangerously-bypass-approvals-and-sandbox` (or `--yolo`) gives approval policy `never` and no sandbox, and
  `-a`/`--ask-for-approval` and `-s`/`--sandbox` give theirs. With bypass, Codex doesn't ask before running MCP tools
  either, as with Claude Code's bypass mode. With none of them, Codex's own `config.toml` decides.

## Answering its prompts

Codex's prompts are answered from Needs You, the phone, a session's page and `fleetlayer session answer`, through the
daemon as above:

- **A command or a file change:** Yes or No.
- **An MCP tool's approval** (Codex asks before a tool such as Playwright's `browser_run_code_unsafe` runs): it shows
  as a permission prompt with the tool's arguments. The choices are Allow, Allow for this session and Always allow
  (each only where Codex offers it), and Deny.
- **A question** (a form of one or more questions), with an answer of your own words where Codex takes one.
- **A question the agent asks while it keeps working** (Codex's "? 1 question" line): it shows with its options and
  a box for your own words. Your answer goes into the session as your message. A message you send the session
  instead of answering also clears the question, but a message from another session doesn't.
- **An MCP server's form:** each field is a question. A list of values gives its options, a yes-or-no field Yes and
  No, and a text or number field takes what you type. A form with no fields is Accept or Decline.
- **An MCP server's link** (to sign in somewhere, say): the link, then Done or Decline.

A device check, a form field Fleetlayer can't show, and wider permission grants are still answered in Codex. Their
item says so and offers no box to write in, since Codex holds new messages until the prompt is answered.
