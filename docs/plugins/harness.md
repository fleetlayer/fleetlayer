# fleetlayer-harness: pi, Codex, OpenCode, Gemini CLI and Cursor

The harness plugins for pi, Codex, OpenCode, Gemini CLI and Cursor's CLI: one binary, run as one plugin per harness
(`fleetlayer-harness pi`, `… opencode`, `… gemini`, `… cursor`). What each harness can do with Fleetlayer is in
[Harnesses](../harnesses.md); this page is what the plugins install, keep and read.

```yaml
plugins:
  - name: opencode
    command: fleetlayer-harness
    args: [opencode]
    config:                  # all optional
      dir: ~/.config/opencode    # the harness's own folder (defaults below)
      install: true              # false takes the shim or hooks out again
      program: opencode          # OpenCode only: the command that exports a session
```

## What each installs

| Harness | Installs | Default folder |
|---|---|---|
| pi | `extensions/fleetlayer.ts`, a pi extension | `~/.pi/agent` (or `$PI_CODING_AGENT_DIR`) |
| OpenCode | `plugins/fleetlayer.js`, an OpenCode plugin | `~/.config/opencode` |
| Gemini CLI | hooks in `settings.json` (`SessionStart`, `SessionEnd`, `BeforeAgent`, `AfterAgent`, `Notification`, `AfterTool`) | `~/.gemini` |
| Cursor | hooks in `hooks.json` (`sessionStart`, `sessionEnd`, `beforeSubmitPrompt`, `stop`) | `~/.cursor` (or `$CURSOR_CONFIG_DIR`) |

It installs only where the harness's folder exists (the harness has run for that user), checks again every five
minutes, and puts its file or hooks back if something rewrites them. Every other setting and hook stays as it was;
files are replaced in one rename. A settings file that isn't plain JSON (Gemini CLI allows comments) is left alone,
and the plugin reports it as its problem (`plugin.status`, shown in `fleetlayer status`). The pi and OpenCode shims
take effect in agents started after they're installed.

`install: false` and a restart of the node take them out again.

## How it talks to the agents

Everything stays on the machine, under `~/.local/state/fleetlayer/harness/<harness>/` (0700):

- **pi and OpenCode:** each agent process writes `<pid>.json` (its sessions, its folder, the pane it runs in) and
  listens on `<pid>.sock` (0600). The plugin delivers a message there (`{"type":"deliver","sessionId","text"}`) and
  follows what each session waits on and what it has queued (`{"type":"watch"}`). A registration whose process has
  gone is removed. OpenCode 1.19 has no queue events: a message typed or delivered while a session works is a user
  message at once, and the next answer takes in every one waiting, so the shim counts as queued the user messages
  first seen while the session was busy, until an answer starts on one of them (that one and every one before it
  leave) or the session goes idle. pi's
  extension also takes a person's words and pictures as their own message (`{"type":"say","sessionId","text",
  "images","messageId"}`, answered `said` or `steered`) and answers the dialog showing (`{"type":"answer",
  "sessionId","prompt","answers"}`). OpenCode's takes `answer` for a permission prompt, through OpenCode's own
  plugin API (`postSessionIdPermissionsPermissionId`: once, always or reject, as the TUI offers them); its questions
  have no reply a plugin can call (the TUI runs no server), so they're answered in its terminal and the plugin says
  so (`answer.only: ["permission"]`). pi's registration says whether it took over pi's dialogs (`"ui":
  "wrapped"`, `"unwrappable"` or `"headless"`): pi's dialogs are answered only when wrapped, and an unwrappable pi
  shows as a problem in the plugin's status.
- **Codex:** nothing is installed. The plugin attaches to Codex's app-server daemon of the same Unix user, as a
  client over its socket (`$CODEX_HOME/app-server-control/app-server-control.sock`, WebSocket JSON-RPC), and never
  to a daemon of another user. It subscribes to the loaded threads (`thread/resume`), reports their status, prompts
  (server requests, answered only for the approvals and questions the person answers; never the others, such as a
  token refresh), turns and rollouts, its daemon queue (`thread/queue/list`, read again on `thread/queue/changed`;
  send now takes each item out and steers it in, starting a turn with it if the turn ended, and puts it back at the
  head if neither works), says through `turn/start` and `turn/steer`, and creates a start's thread
  (`thread/start` with Fleetlayer's MCP server, `thread/name/set`), starting the daemon first when no Codex runs.
  A resume gives the existing thread the server the same way (`thread/resume` with it in the config), since Codex
  keeps a thread's config only while its daemon runs. When the daemon goes away, the plugin notices at once and
  starts a new one for the next start or resume. When claude-auth-manager changes Codex's sign-in (it touches
  `~/.local/state/fleetlayer/codex-signin-changed`), the plugin restarts the daemon, which reads its sign-in only when
  it starts: at once when no thread is working, else once none is, saying so in its status meanwhile.
  Its subagents (child threads spawned with `spawn_agent`) are read from the rollouts, so they're there with no
  daemon too: the parent's `CollabAgentToolCall` spawns give each one's task and nickname, and the child's own rollout
  (`parent_thread_id` on its first line) its transcript and whether its last turn ended. A child thread is never a
  session of its own, and an approval it asks for shows on its parent's session. The daemon's short-lived threads (a
  title's, `ephemeral`) are left alone.
- **Gemini CLI and Cursor:** each hook runs `fleetlayer-harness hook <harness>`, which adds the agent's process ID
  and pane to the event and passes it to `hooks.sock`, then exits 0 with no output (Cursor gets the empty answer it
  expects). In a herdr pane, Gemini CLI's hook also reports the session's state to herdr (`herdr pane report-agent
  --source fleetlayer:gemini`, released when the session ends), since herdr doesn't recognise Gemini CLI's process
  everywhere. It never blocks or changes what the agent does, and does nothing when the plugin isn't running. The
  sessions seen are kept in `sessions.json`, and a session whose agent has exited is dropped.

pi's and Codex's plugins publish their accounts' usage as readings (`pi.tokens`; `codex.usage`, `codex.tokens`:
[protocol, readings](../protocol.md#9-readings)), which needs `grants: [reading.publish]` on their entry in node.yaml
(`fleetlayer up` writes it). Without the grant the node drops them and shows the plugin's problem saying so.

Any process of the same Unix user can reach those sockets, as it can reach the agents' own files: the node's Unix user
is the trust boundary ([concepts](../concepts.md)).

## Transcripts

Each plugin writes a copy of a session's transcript in `transcripts/<session>.jsonl`, in Fleetlayer's
`fleetlayer-jsonl` format: Claude Code's JSONL shape, cut down to user and assistant lines with text, tool calls and
tool results (a result past 16 KB is cut). So `fleetlayer transcript`, transcript search and the phone's conversation
view read every harness the same way. The copy is written again when the harness's own file is newer; OpenCode's
comes from `opencode export` (at most once every five seconds). Search covers the newest 300 sessions of each harness.

## Starting sessions

- **Getting a folder ready** (`harness/prepare`, right before a session opens there with nobody watching): pi gets the
  folder in `~/.pi/agent/trust.json` (`"<folder>": true`, so pi loads the project's own extensions and settings
  without asking), Gemini CLI in `~/.gemini/trustedFolders.json` (`"<folder>": "TRUST_FOLDER"`), Cursor a
  `.workspace-trusted` file in `~/.cursor/projects/<folder as a slug>/`, Codex a `[projects."<folder>"] trust_level =
  "trusted"` table at the end of `~/.codex/config.toml` (the rest of the file left exactly as it was; a folder whose
  trust the file already sets, `untrusted` included, is left to you). OpenCode doesn't ask. pi's and Gemini CLI's
  trust cover every folder below, and Codex's a whole Git repository from its root, so for them the plugin refuses
  `/`, the home folder and any folder above it: start a session in a project's own folder. Every harness refuses a folder another user owns or can write in (a
  shared folder such as `/tmp`, anything with the sticky bit), since the harness would run what they put there. Each folder it trusts is recorded in `trusted.json` in its state folder;
  a start that fails takes that folder's entry back if that start added it (never one a running session relies on),
  and `install: false` takes back every entry it added. A folder
  you had trusted yourself is never touched. To remove one by hand, delete its line from those files.
- **Resuming by ID** (`harness/locate`): pi's session file names the folder, OpenCode's export does, Gemini CLI's
  hooks and its `.project_root` file do, Cursor's hooks do.

## Limits

- Answering a blocked prompt from elsewhere (`fleetlayer session answer`) is Claude Code's only, for now: these
  plugins report the prompt, and you answer it in the terminal.
- OpenCode 2 (beta) has a new plugin API; the shim is written for OpenCode 1.
- Where herdr doesn't recognise Gemini CLI (seen on Linux), messages to Gemini CLI sessions fail: the session is
  listed, with its status and prompts, but herdr won't type into it ([Harnesses](../harnesses.md#how-each-is-reached)).
- Cursor's transcript format isn't documented: lines that don't look like a user or assistant turn are left out of
  the copy.
- Subagents' transcripts are listed only for Codex.
