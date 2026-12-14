# Cursor

The harness plugin for Cursor's command-line agent (`cursor-agent`): its sessions in your fleet with their status,
through its hooks, and transcripts in Fleetlayer's shape. Messages don't reach a Cursor session yet: Fleetlayer can't
read its input box, so it doesn't type into it, and the sender is told. It's `fleetlayer-harness cursor`, which ships
with Fleetlayer. What Cursor can do with Fleetlayer, beside the other harnesses, is in [Harnesses](../harnesses.md).

```yaml
plugins:
  - name: cursor
    command: fleetlayer-harness
    args: [cursor]
    config:                 # all optional
      dir: ~/.cursor        # Cursor's own folder (default, or $CURSOR_CONFIG_DIR)
      install: true         # false takes the hooks out again
```

## What it installs

Hooks in Cursor's `hooks.json`: `sessionStart`, `sessionEnd`, `beforeSubmitPrompt` and `stop`. They're installed only
when the folder exists (Cursor has run for that user), checked again every five minutes, and put back if something
rewrites them. Every other hook stays as it was, and the file is replaced in one rename. A `hooks.json` that isn't
plain JSON is left alone, and the plugin reports it as its problem (`plugin.status`, shown in `fleetlayer status`).
`install: false` and a restart of the node take the hooks out again.

## How it hears Cursor

Each hook runs `fleetlayer-harness hook cursor`, which adds the agent's process ID and pane to the event, passes it to
`~/.local/state/fleetlayer/harness/cursor/hooks.sock`, and exits 0 with the empty answer Cursor expects. It never
blocks or changes what the agent does, and does nothing when the plugin isn't running. The sessions seen are kept in
`sessions.json`, and a session whose agent has exited is dropped.

Any process of the same Unix user can reach that socket, as it can reach Cursor's own files: the node's Unix user is
the trust boundary ([concepts](../concepts.md)).

## Transcripts

The plugin keeps a copy of each session's transcript in `transcripts/<session>.jsonl`, in Fleetlayer's
`fleetlayer-jsonl` format: Claude Code's JSONL shape, cut down to user and assistant lines with text, tool calls and
tool results (a result past 16 KB is cut). So `fleetlayer transcript`, transcript search and the phone's conversation
view read Cursor as they read every harness. The copy is written again when Cursor's own file is newer. Search covers
the newest 300 sessions.

## Starting and resuming sessions

- **Before a start** (`harness/prepare`), the folder gets a `.workspace-trusted` file in
  `~/.cursor/projects/<folder as a slug>/`. The plugin refuses a folder another user owns or can write in (a shared
  folder such as `/tmp`, anything with the sticky bit), since Cursor would run what they put there.
- Each folder it trusts is recorded in `trusted.json` in its state folder. A start that fails takes that folder's
  entry back if that start added it (never one a running session relies on), and `install: false` takes back every
  entry it added. A folder you had trusted yourself is never touched. To remove one by hand, delete its file.
- **Resuming by ID** (`harness/locate`) finds the folder through its hooks.

## Limits

- Cursor's transcript format isn't documented: lines that don't look like a user or assistant turn are left out of the
  copy.
- Cursor's prompts are read from the screen and answered in its terminal (or with `fleetlayer attach`): answering
  from elsewhere (`fleetlayer session answer`) works for Claude Code, Codex, pi and OpenCode's permission prompts, not
  Cursor.
- Subagents' transcripts aren't listed for Cursor.
