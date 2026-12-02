# OpenCode

The harness plugin for [OpenCode](https://opencode.ai): messages delivered straight into an OpenCode session, its
permission prompts answered from anywhere, what it has queued, and a transcript in Fleetlayer's shape. It's
`fleetlayer-harness opencode`, which ships with Fleetlayer. What OpenCode can do with Fleetlayer, beside the other
harnesses, is in [Harnesses](../harnesses.md).

```yaml
plugins:
  - name: opencode
    command: fleetlayer-harness
    args: [opencode]
    config:                        # all optional
      dir: ~/.config/opencode      # OpenCode's own folder (default)
      install: true                # false takes the plugin file out again
      program: opencode            # the command that exports a session
```

## What it installs

`plugins/fleetlayer.js` in OpenCode's folder, an OpenCode plugin. It's installed only when the folder exists (OpenCode
has run for that user), checked again every five minutes, and put back if something removes or rewrites it; the file
is replaced in one rename. It takes effect in OpenCode sessions started after it's installed. `install: false` and a
restart of the node take it out again.

## How it reaches OpenCode

Everything stays on the machine, under `~/.local/state/fleetlayer/harness/opencode/` (0700). Each OpenCode process
writes `<pid>.json` (its sessions, its folder, the pane it runs in) and listens on `<pid>.sock` (0600). The plugin:

- delivers a message there (`{"type":"deliver","sessionId","text"}`), so it shows in the person's tab with nothing
  typed into it;
- follows what each session waits on and what it has queued (`{"type":"watch"}`);
- answers a permission prompt (`{"type":"answer",…}`) through OpenCode's own plugin API
  (`postSessionIdPermissionsPermissionId`: once, always or reject, as the TUI offers them).

OpenCode's questions have no reply a plugin can call (the TUI runs no server), so they're answered in its terminal,
and the plugin says so (`answer.only: ["permission"]`).

OpenCode 1.19 has no queue events: a message typed or delivered while a session works is a user message at once, and
the next answer takes in every one waiting. So the plugin counts as queued the user messages first seen while the
session was busy, until an answer starts on one of them (that one and every one before it leave) or the session goes
idle. A registration whose process has gone is removed.

Any process of the same Unix user can reach those sockets, as it can reach OpenCode's own files: the node's Unix user
is the trust boundary ([concepts](../concepts.md)).

## Transcripts

The plugin keeps a copy of each session's transcript in `transcripts/<session>.jsonl`, in Fleetlayer's
`fleetlayer-jsonl` format: Claude Code's JSONL shape, cut down to user and assistant lines with text, tool calls and
tool results (a result past 16 KB is cut). It comes from `opencode export` (`program:`), at most once every five
seconds. So `fleetlayer transcript`, transcript search and the phone's conversation view read OpenCode as they read
every harness. Search covers the newest 300 sessions.

## Starting and resuming sessions

- OpenCode doesn't ask whether to trust a folder, so nothing is written before a start. The plugin still refuses a
  folder another user owns or can write in (a shared folder such as `/tmp`, anything with the sticky bit), since
  OpenCode would run what they put there.
- **Resuming by ID** (`harness/locate`) finds the folder in OpenCode's export.

## Limits

- OpenCode 2 (beta) has a new plugin API; the plugin file is written for OpenCode 1.
- Questions are answered in OpenCode's terminal, not from elsewhere (see above).
- Subagents' transcripts aren't listed for OpenCode.
