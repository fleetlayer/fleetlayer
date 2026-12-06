# pi

The harness plugin for [pi](https://github.com/badlogic/pi-mono): messages delivered straight into a pi session,
its dialogs answered from anywhere, a person's own messages and pictures from the phone or a page, its usage, and a
transcript in Fleetlayer's shape. It's `fleetlayer-harness pi`, which ships with Fleetlayer. What pi can do with
Fleetlayer, beside the other harnesses, is in [Harnesses](../harnesses.md).

```yaml
plugins:
  - name: pi
    command: fleetlayer-harness
    args: [pi]
    grants: [reading.publish]   # its accounts' usage as readings (fleetlayer up writes it)
    config:                     # all optional
      dir: ~/.pi/agent          # pi's own folder (default, or $PI_CODING_AGENT_DIR)
      install: true             # false takes the extension out again
```

## What it installs

`extensions/fleetlayer.ts` in pi's folder, a pi extension. It's installed only when the folder exists (pi has run for
that user), checked again every five minutes, and put back if something removes or rewrites it; the file is replaced
in one rename. It takes effect in pi sessions started after it's installed. `install: false` and a restart of the node
take it out again.

## How it reaches pi

Everything stays on the machine, under `~/.local/state/fleetlayer/harness/pi/` (0700). Each pi process writes
`<pid>.json` (its sessions, its folder, the pane it runs in) and listens on `<pid>.sock` (0600). The plugin:

- delivers a message there (`{"type":"deliver","sessionId","text"}`), so it shows in the person's tab with nothing
  typed into it;
- follows what each session waits on and what it has queued (`{"type":"watch"}`);
- passes on a person's own words and pictures as their message (`{"type":"say","sessionId","text","images",
  "messageId"}`, answered `said` or `steered`);
- answers the dialog showing (`{"type":"answer","sessionId","prompt","answers"}`).

pi's registration says whether the extension took over pi's dialogs (`"ui": "wrapped"`, `"unwrappable"` or
`"headless"`). Dialogs are answered only when wrapped; an unwrappable pi shows as a problem in the plugin's status
(`plugin.status`, shown in `fleetlayer status`). A registration whose process has gone is removed.

Its accounts' usage is published as `pi.tokens` readings ([protocol, readings](../protocol.md#9-readings)), which
needs `grants: [reading.publish]` on its entry. Without the grant the node drops them and the plugin's status says
why.

Any process of the same Unix user can reach those sockets, as it can reach pi's own files: the node's Unix user is
the trust boundary ([concepts](../concepts.md)).

## Transcripts

The plugin keeps a copy of each session's transcript in `transcripts/<session>.jsonl`, in Fleetlayer's
`fleetlayer-jsonl` format: Claude Code's JSONL shape, cut down to user and assistant lines with text, tool calls and
tool results (a result past 16 KB is cut). So `fleetlayer transcript`, transcript search and the phone's conversation
view read pi as they read every harness. The copy is written again when pi's own file is newer. It follows the conversation
as pi does, from the last entry back to the start, so a branch left behind by `/tree` or a fork isn't mixed in.
Search covers the newest 300 sessions.

## Starting and resuming sessions

- **Before a start** (`harness/prepare`), the folder goes in `~/.pi/agent/trust.json` (`"<folder>": true`), so pi
  loads the project's own extensions and settings without asking. pi's trust covers every folder below, so the plugin
  refuses `/`, the home folder and any folder above it: start a session in a project's own folder. It also refuses a
  folder another user owns or can write in (a shared folder such as `/tmp`, anything with the sticky bit), since pi
  would run what they put there.
- Each folder it trusts is recorded in `trusted.json` in its state folder. A start that fails takes that folder's
  entry back if that start added it (never one a running session relies on), and `install: false` takes back every
  entry it added. A folder you had trusted yourself is never touched. To remove one by hand, delete its line.
- **Resuming by ID** (`harness/locate`) finds the folder in pi's session file.

## Limits

- A pi whose dialogs the extension couldn't take over (`"ui": "unwrappable"`) shows its prompts, but they're
  answered only in its terminal. Wrapped dialogs are answered from the phone, a page or `fleetlayer session answer`,
  through the extension as above; whichever answers first, Fleetlayer or the terminal, wins.
- Subagents' transcripts aren't listed for pi.
