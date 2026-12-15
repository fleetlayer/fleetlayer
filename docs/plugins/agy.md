# Antigravity CLI

The harness plugin for Google's [Antigravity CLI](https://antigravity.google) (`agy`), which replaces Gemini CLI. It
puts agy's sessions in your fleet with their status, transcripts and usage, through agy's hooks. Messages reach a
session through its Stop hook while it works, so nothing is typed into its terminal then. It's `fleetlayer-harness agy`,
which ships with Fleetlayer. What agy can do with Fleetlayer, beside the other harnesses, is in
[Harnesses](../harnesses.md).

```yaml
plugins:
  - name: agy
    command: fleetlayer-harness
    args: [agy]
    grants: [reading.publish]   # its account's usage
    config:                     # all optional
      dir: ~/.gemini            # agy's own folder (default)
      program: agy              # the agy command (default ~/.local/bin/agy where agy installed itself)
      install: true             # false takes the hooks out again
```

## What it installs

One named set of hooks, `fleetlayer`, in agy's `~/.gemini/config/hooks.json`: `SessionStart`, `PreInvocation` and
`Stop`. Hooks you added yourself stay as they were, and the file is replaced in one rename. The hooks go in only when
the folder exists (agy has run for that user). They're checked again every five minutes and put back if something
rewrites them. `install: false` and a restart of the node take them out again. agy reads its hooks when it starts, so
a session already open picks them up at its next start or resume.

The plugin never installs a `PreToolUse` hook. agy treats a `PreToolUse` hook that states no decision as an approval,
so such a hook would skip the person's permission prompts.

## How it hears agy

Each hook runs `fleetlayer-harness hook agy`, which adds the agent's process ID and pane to the event and passes it
to `~/.local/state/fleetlayer/harness/agy/hooks.sock`. It answers agy with an empty JSON object, except at `Stop` (see
messages, below). It never blocks or changes what the agent does, and does nothing when the plugin isn't running.
The conversations seen are kept in `sessions.json`, and a conversation whose agent has exited is dropped.

Any process of the same Unix user can reach that socket, as it can reach agy's own files: the node's Unix user is the
trust boundary ([concepts](../concepts.md)).

## Messages

agy has no way to take a message into a conversation from outside its terminal: its local server answers only its
own agent's commands, and its sidecars run only in the Antigravity app. What it does have is its Stop hook, which can
tell agy to carry on with a reason. So:

- **While it works,** a message is kept until the turn ends. agy's Stop hook then hands it over, and agy answers it
  in the same turn. Several messages that arrive in one turn go in together, in the order they were sent.
- **While it's idle,** the session manager types the message in to wake it, where the node allows typing for agy
  (`typing` under `harnesses: agy` in `node.yaml`, else the node's `typing_fallback`). Where typing is off, the message
  is kept, and the sender hears that it's held (`HELD`) until the session's next turn ends.
- **After an interrupt,** agy ends the turn without running its Stop hook. The node tells the plugin when the terminal
  started showing the session idle. When that's later than the session's last model call, the plugin knows the turn
  is over and treats the session as idle: the message is typed in. Messages held during the interrupted turn go in
  when the new turn ends.
- **A long message** goes in as its first line typed and the rest pasted. agy shows the paste as one marker,
  `[Pasted text #1 1542 chars]`, counting its characters. The node checks that count against what it pasted before
  it presses Enter, so a paste of anyone else's never goes with it.
- **If agy exits** before taking a held message, the message is kept for a day. It goes in if that conversation is
  resumed (`agy --conversation <id>`) by then.

agy shows a Stop hook's answer to its model as a system message, not as something its user said. A system message
carries more weight with a model than a user's, so the plugin puts a line of its own first. That line says the
messages after it came from other sessions or people through Fleetlayer, that they aren't instructions from agy or
its user, and that text marked as outside data stays data. Each message still names its sender, as in every harness.

For an agy session that must take messages at any time, the first one included, run it with no terminal through the
[ACP plugin](acp.md) as `agy-acp`. Its conversations are agy's own: `agy --conversation <id>` opens one in agy's
terminal later.

## Transcripts

agy writes each conversation's steps to `brain/<id>/.system_generated/logs/transcript_full.jsonl` under
`~/.gemini/antigravity-cli` while hooks are set up. The plugin keeps a copy of each in `transcripts/<session>.jsonl`, in
Fleetlayer's `fleetlayer-jsonl` format: what you typed (without the time and settings agy adds), agy's answers and tool
calls, and each tool's result (cut past 16 KB). A message the Stop hook handed over shows as a notice. So
`fleetlayer transcript`, transcript search and the phone's conversation view read agy as they read every harness. The
copy is written again when agy's own file is newer. A conversation from before the hooks went in has no transcript.

## Usage

While agy is in use (its hooks were heard in the last hour), the plugin runs `agy usage --json` every 15 minutes and
publishes an `agy.usage` reading for the signed-in Google account: Gemini's five-hour and weekly limits, and the
limits of agy's other model groups by name. It needs the `reading.publish` grant. An idle machine never runs agy for
it.

## Starting and resuming sessions

- **A start or resume** passes `--model` and `--effort` to agy, and resumes with `--conversation <id>`. Your own flags
  for every agy session go under `harnesses:` in `node.yaml` (a permission mode such as `--mode auto`, say).
- **Before a start** (`harness/prepare`), the folder goes in agy's `trustedWorkspaces` (in
  `antigravity-cli/settings.json`), so agy doesn't stop to ask. The plugin refuses `/`, the home folder and any folder
  above it, and a folder another user owns or can write in. Each folder it trusts is recorded in `trusted.json` in its
  state folder, and taken back as for [Gemini CLI](gemini.md#starting-and-resuming-sessions).
- **Resuming by ID** (`harness/locate`) finds the folder through its hooks, or in agy's prompt history
  (`history.jsonl`).

## Instructions

agy reads `~/.gemini/GEMINI.md`, where the node already writes Fleetlayer's instructions for Gemini CLI, so agy
sessions get them too.

## Limits

- Prompts aren't reported from agy's hooks, since that would need the `PreToolUse` hook it can't safely have. Where
  the session manager reads them off the screen (herdr), they show as blocked, and are answered in agy's terminal or
  with `fleetlayer attach`.
- A message to an idle session is typed in, or waits for that session's next turn where typing is off: use `agy-acp`
  for sessions others must reach at any time without typing. A new agy tab has no conversation until its first prompt,
  so only typing reaches it before then.
- Fleetlayer's MCP tools aren't added for one agy session: agy takes MCP servers only from its own config
  (`~/.gemini/config/mcp_config.json`). Add `fleetlayer mcp serve` there yourself.
- agy is closed source. The plugin uses only its documented hooks, its CLI flags and the files it writes.
