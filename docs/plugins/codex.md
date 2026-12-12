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

## What it installs

Nothing. The plugin is a client of Codex's own app-server daemon.

## How it reaches Codex

It attaches to the app-server daemon of the same Unix user, over its socket
(`$CODEX_HOME/app-server-control/app-server-control.sock`, WebSocket JSON-RPC), and never to a daemon of another
user. Through it, the plugin:

- **follows the loaded threads** (`thread/resume`): their status, turns and rollouts;
- **reports prompts**: the daemon's server requests, answered only for the approvals and questions the person answers,
  never the others (such as a token refresh);
- **follows the daemon's queue** (`thread/queue/list`, read again on `thread/queue/changed`). Send now takes each item
  out and steers it in, starting a turn with it if the turn ended, and puts it back at the head if neither works;
- **says** through `turn/start` and `turn/steer`;
- **starts** a session's thread (`thread/start` with Fleetlayer's MCP server, `thread/name/set`), starting the daemon
  first when no Codex runs. A resume gives the existing thread the server the same way (`thread/resume` with it in
  the config), since Codex keeps a thread's config only while its daemon runs.

When the daemon goes away, the plugin notices at once and starts a new one for the next start or resume. When
[ai-auth](ai-auth.md) changes Codex's sign-in (it touches
`~/.local/state/fleetlayer/codex-signin-changed`), the plugin restarts the daemon, which reads its sign-in only when it
starts: at once when no thread is working, else once none is, saying so in its status meanwhile.

**Subagents** (child threads spawned with `spawn_agent`) are read from the rollouts, so they're there with no daemon
too: the parent's `CollabAgentToolCall` spawns give each one's task and nickname, and the child's own rollout
(`parent_thread_id` on its first line) gives its transcript and whether its last turn ended. A child thread is never a
session of its own, and an approval it asks for shows on its parent's session. The daemon's short-lived threads (a
title's, `ephemeral`) are left alone.

Its accounts' usage is published as `codex.usage` and `codex.tokens` readings
([protocol, readings](../protocol.md#9-readings)), which needs `grants: [reading.publish]` on its entry. Without the
grant the node drops them and the plugin's status says why.

Any process of the same Unix user can reach the daemon's socket, as it can reach Codex's own files: the node's Unix
user is the trust boundary ([concepts](../concepts.md)).

## Which session is calling

Codex runs each command from its daemon, not from the tab, so the tab's environment doesn't reach it. A `fleetlayer`
command a Codex thread runs names its session by `CODEX_THREAD_ID`, which Codex sets for every command. A call to
Fleetlayer's MCP tools, or to a shared tool such as the browser, names it by the thread Codex puts in each call. So
`fleetlayer me`, messages and the browser's tab group all carry the session's name, as they do for Claude Code.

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
- **Resuming by ID** opens the existing thread through the daemon, as above, however the session first started. A
  long thread can take the plugin a while to list: until it does, the session shows as its tab, and the two become one
  once it's listed.
- **Closing a session** lets go of its thread: the plugin unsubscribes, so Codex's daemon unloads it once nothing else
  holds it (`thread_unload_delay_secs`, a minute by default) and the session leaves the list. A thread still loaded
  five minutes later has another holder, such as a TUI you resumed by hand, and is followed again.

Tested with Codex 0.172, with an end-to-end check in `plugins/harness/e2e/codex/run`.

## Answering its prompts

Codex's approvals and its questions (a form of one or more questions) are answered from the dashboard, the phone and
`fleetlayer session answer`, through the daemon as above, with an answer of your own words where Codex takes one.
