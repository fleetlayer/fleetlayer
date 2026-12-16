# Gemini CLI

Google is replacing Gemini CLI with the [Antigravity CLI](agy.md), which has a plugin of its own. This one keeps
working for people still on Gemini CLI.

The harness plugin for [Gemini CLI](https://github.com/google-gemini/gemini-cli): Gemini CLI's sessions in your fleet
with their status and prompts, through its hooks, and transcripts in Fleetlayer's shape. Messages don't reach a Gemini
CLI session yet: Fleetlayer can't read its input box, so it doesn't type into it, and the sender is told. It's
`fleetlayer-harness gemini`, which ships with Fleetlayer. What Gemini CLI can do with Fleetlayer, beside the other
harnesses, is in [Harnesses](../harnesses.md).

```yaml
plugins:
  - name: gemini
    command: fleetlayer-harness
    args: [gemini]
    config:                 # all optional
      dir: ~/.gemini        # Gemini CLI's own folder (default)
      install: true         # false takes the hooks out again
```

## What it installs

Hooks in Gemini CLI's `settings.json`: `SessionStart`, `SessionEnd`, `BeforeAgent`, `AfterAgent`, `Notification` and
`AfterTool`. They're installed only when the folder exists (Gemini CLI has run for that user), checked again every
five minutes, and put back if something rewrites them. Every other setting and hook stays as it was, and the file is
replaced in one rename. A `settings.json` that isn't plain JSON (Gemini CLI allows comments) is left alone, and the
plugin reports it as its problem (`plugin.status`, shown in `fleetlayer status`). `install: false` and a restart of
the node take the hooks out again.

## How it hears Gemini CLI

Each hook runs `fleetlayer-harness hook gemini`, which adds the agent's process ID and pane to the event, passes it to
`~/.local/state/fleetlayer/harness/gemini/hooks.sock`, and exits 0 with no output. It never blocks or changes what the
agent does, and does nothing when the plugin isn't running. The sessions seen are kept in `sessions.json`, and a
session whose agent has exited is dropped.

In a herdr pane, the hook also reports the session's state to herdr (`herdr pane report-agent --source
fleetlayer:gemini`, released when the session ends), since herdr doesn't recognise Gemini CLI's process everywhere.

Any process of the same Unix user can reach that socket, as it can reach Gemini CLI's own files: the node's Unix user
is the trust boundary ([concepts](../concepts.md)).

## Transcripts

The plugin keeps a copy of each session's transcript in `transcripts/<session>.jsonl`, in Fleetlayer's
`fleetlayer-jsonl` format: Claude Code's JSONL shape, cut down to user and assistant lines with text, tool calls and
tool results (a result past 16 KB is cut). So `fleetlayer transcript`, transcript search and the phone's conversation
view read Gemini CLI as they read every harness. The copy is written again when Gemini CLI's own file is newer.
Search covers the newest 300 sessions.

## Starting and resuming sessions

- **Before a start** (`harness/prepare`), the folder goes in `~/.gemini/trustedFolders.json`
  (`"<folder>": "TRUST_FOLDER"`). Gemini CLI's trust covers every folder below, so the plugin refuses `/`, the home
  folder and any folder above it: start a session in a project's own folder. It also refuses a folder another user
  owns or can write in (a shared folder such as `/tmp`, anything with the sticky bit), since Gemini CLI would run what
  they put there.
- Each folder it trusts is recorded in `trusted.json` in its state folder. A start that fails takes that folder's
  entry back if that start added it (never one a running session relies on), and `install: false` takes back every
  entry it added. A folder you had trusted yourself is never touched. To remove one by hand, delete its line.
- **Resuming by ID** (`harness/locate`) finds the folder through its hooks and its `.project_root` file.

## Limits

- Prompts are reported, and answered in Gemini CLI's terminal (or with `fleetlayer attach`): answering from elsewhere
  (`fleetlayer session answer`) works for Claude Code, Codex, pi and OpenCode's permission prompts, not Gemini CLI.
- Messages to its sessions aren't delivered: Fleetlayer types only into input boxes it can read, and it can't read
  Gemini CLI's ([Typing a message in](../harnesses.md#typing-a-message-in)).
- Subagents' transcripts aren't listed for Gemini CLI.
