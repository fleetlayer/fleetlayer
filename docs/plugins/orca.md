# fleetlayer-orca

The session manager plugin for [Orca](https://orca.dev), the agent IDE. Keep working in Orca as you do now: the
Claude Code, Codex and other agents in Orca's terminals and its chat panel join your fleet, with their status, messages from any session
by name, sessions started and resumed in Orca from anywhere, and close and interrupt. [Fleetlayer and Orca](../orca.md) explains how the two fit.

It talks to the running Orca over the same local socket Orca's own command line uses, and never takes a session over.

## Setup

Run Orca as usual: the desktop app, or `orca serve` on a machine with no screen. `fleetlayer up` adds the plugin when
Orca has run on the computer for your user. On a computer set up before that, `fleetlayer up` says the plugin is
missing from `node.yaml`, and `fleetlayer up --add orca` adds it (or [add it by hand](#adding-it-by-hand)).

The plugin finds Orca through the `orca-runtime.json` file in Orca's profile folder, which Orca writes when it starts
and readable only by your Unix user, so the node must run as the same user as Orca. With Orca closed, the plugin lists no sessions and isn't
counted as failing: it picks the sessions up again when Orca starts.

Run it beside the Claude Code plugin (`fleetlayer-claude-code`): messages to Claude Code then arrive through Claude
Code's own messaging channel, labelled with who sent them, and this plugin types a message in only for agents that
have no channel of their own.

## What it does

- **Sessions.** Each agent in an Orca terminal is a session. It goes by its worktree's name, as Orca's sidebar shows
  it (`fix-login@laptop`). When one worktree runs several agents, each is `<worktree>/<pane>`, after the title the
  agent gave its terminal (Claude Code's is its conversation's title). A pane you named in Orca goes by that name. A
  Claude Code session is known by its own session ID, read from Claude Code's session registry and matched to its Orca
  terminal by the process running there (Claude Code's own, when an old entry's process number now belongs to a shell
  in the same terminal). Other agents go by their terminal (`@term_…`).
- **Chats.** An agent in Orca's chat panel is a session too, named the same way (`<worktree>/<the chat's title>` beside
  other agents), from its first message on. Its address is the chat's conversation (`@orca_session_id:…`), which stays
  the same after a `/clear`, and a Claude Code chat is matched to its own session ID like a terminal's. Messages go
  through Orca's chat (`agent.send`), which queues one behind a turn that's running, so a chat waiting on you takes
  messages too. Interrupting is Orca's Stop; closing closes the chat in Orca, which keeps the conversation for you to
  open again. Sessions you start from the fleet open in a terminal unless you ask for a chat.
- **Status.** From the status Orca keeps for each agent: `working`, `done` when it finished a turn, and `blocked` when
  it waits on you (a permission prompt, or a question it asked). Orca's local socket doesn't send changes, so the
  plugin reads them every 2 seconds while an agent works or waits on you, every 5 seconds when all is quiet, and every
  15 seconds while Orca isn't running.
- **Messages.** Pasted into the terminal as one prompt, then Return. Orca holds Return back if a dialog is on the
  screen, and the plugin reports that delivery as failed rather than leaving your message half-sent. A message
  to a blocked agent is refused ("it's waiting on a person") rather than typed into its prompt.
- **Starting and resuming.** `fleetlayer session start --manager orca --tab <name> --cwd <folder>` opens a new terminal in the Orca
  worktree that holds the folder (the deepest, when worktrees nest), in the background so it doesn't take your focus,
  running the agent with your Fleetlayer settings for it (`harnesses:` in `node.yaml`, the account Fleetlayer picks).
  The tab, and the pane where the desktop app can name it, take the session's name, which it keeps whatever title the
  agent gives its terminal. The first prompt goes in once Orca sees the agent ready for input, up to a minute. A
  resume opens the same way with the agent's resume command. A folder outside every Orca worktree is refused, naming
  the worktrees: add the repository in Orca first. Without `--manager`, a session opens in the first session manager
  in `node.yaml` that can open one, and `fleetlayer up` lists Orca after herdr, Rex and tmux.
- **Starting as a chat.** Add `--chat` to open Claude Code in Orca's chat panel instead of a terminal, with the first
  prompt sent once the chat is ready. The chat takes the session's name, in the fleet and in Orca's chat list, and
  keeps it whatever title Claude Code gives the conversation. The plugin keeps the names of the chats it opened in
  `chat-names.json` in its state folder, so they survive a restart. Orca runs a chat its own way: it takes its permission mode and its account from
  Orca's chat settings (Agent permissions), like a chat you open in Orca yourself, and only a model and an effort from
  Fleetlayer. A permission mode in `node.yaml`'s arguments for Claude Code (`--dangerously-skip-permissions`,
  `--permission-mode`) is for terminals and goes unused. Any other argument there or in a preset's `args:` (a
  `--disallowedTools` list, a system prompt) refuses the chat, naming the argument, because a chat can't take it: start
  that session in a terminal. An approval to start a session
  names a chat, and approving one in a terminal doesn't approve it as a chat. Fleetlayer's own tools reach a chat only if Claude Code's settings name
  the `fleetlayer` MCP server. Other session managers refuse `--chat`, and so does Orca when chats are off on that host.
- **Closing and interrupting.** Closing a session closes its Orca terminal. Interrupting presses Esc.
- **Watching and typing.** `fleetlayer attach <name>@<node>` shows an agent's Orca terminal, as do the apps wherever they
  show a session's terminal. Orca's local connection sends no output as it happens, so the plugin reads the screen
  as Orca draws it a few times a second. The screen comes as plain text: no colours and no cursor. Keys and pastes go in
  as you type them, and the terminal keeps its size in Orca whatever size your window is. A chat has no terminal to
  attach to: `fleetlayer transcript` reads it.

Agents on paired Orca servers aren't listed: the plugin reads the Orca on its own machine (which includes the agents it
runs on SSH hosts). Put a node beside each Orca server instead.

## Approvals and Orca's permission settings

Orca starts agents with their permission-bypass flag (`--dangerously-skip-permissions` for Claude Code) unless you
change **Agent permissions** in Orca's settings. Sessions you start in Orca follow that setting. Sessions you start
from the fleet follow your Fleetlayer settings instead (the harness's normal mode unless you chose otherwise), so they
ask before they act. Fleetlayer shows a permission prompt only when the agent asks one: with bypass on, there's nothing
to approve.

Orca adds Claude Code hooks to `~/.claude/settings.json`, among them a `PermissionRequest` hook. Claude Code switches
off `CLAUDE_CODE_EVEN_MORE_DANGEROUSLY_SKIP_PERMISSIONS` in every session whose settings carry a `PermissionRequest`
hook, inside Orca or not. Fleetlayer installs no such hook, and never removes Orca's. The plugin's status shows
`orcaPermissionRequestHook: true` when that hook is there (`fleetlayer readings plugin.status`), so you know why the
setting has no effect.

## Health

The plugin reports how it's doing every minute or so. A running Orca whose sessions it can't read (a changed answer
after an Orca update, a refused token) shows the plugin as failing, with the reason, in `fleetlayer status` and on the
dashboard's Overview and Readings pages, and turns the node's health check red.

The rest of the report is in its `plugin.status` reading, which `fleetlayer readings plugin.status` prints for every
machine you can see:

```json
{"plugin": "orca", "problem": null,
 "detail": {"orca": "running", "agents": 3, "omittedHosts": [], "orcaPermissionRequestHook": true}}
```

`agents` is how many agents it lists, `omittedHosts` names the hosts Orca knows of but this node doesn't list (agents
on another machine Orca reaches over SSH), and `orcaPermissionRequestHook` is the hook described above. When Orca isn't
running, `orca` says so and the plugin stays healthy: there's nothing to list.

## Security

It sees every agent terminal and chat in its user's Orca (the worktree, the folder, the agent and its status). It opens a
terminal only to start or resume a session, and types into one, or sends to a chat, only to deliver a message or a first
prompt, or to stop a turn when someone interrupts the session, under the access policy. It reads a terminal's screen
only while someone attaches to it, and types there only what a person attached with `attach` access types (`read`
access only watches). A paste can't end itself early and type keys of its own. It
reads Orca's token from the runtime file each time it calls, and never writes Orca's files or Claude Code's settings.

## Adding it by hand

```yaml
plugins:
  - name: orca
    command: fleetlayer-orca
    config:
      # user_data: ~/.config/orca   # Orca's profile folder (default: Orca's own, or $ORCA_USER_DATA_PATH)
      # claude_dir: ~/.claude       # where Claude Code keeps its session registry
      # state_dir: ~/.local/state/fleetlayer/orca   # the names of the chats it opened
```

## Testing it

`cargo test -p fleetlayer-orca --test orca_serve -- --ignored` runs the plugin against a real Orca: Orca's headless
server for Linux (`orca serve`, from the release `scripts/fetch-orca-server` pins and checks by its checksum) in a
throwaway HOME, a git repository added to it, agents that are a stand-in `claude` reporting through the Claude Code hook
Orca installs and writing Claude Code's session registry, and the plugin driven over JSON-RPC as the node drives it. It
checks listing an agent the person started with its Claude Code session ID, delivering a message, refusing an address
that isn't an agent, opening a session with its environment and first prompt, and closing it. It downloads about 70 MB
the first time, so it's skipped by a plain `cargo test`; CI runs it. Set `ORCA_SERVER` to an `orca-ide` launcher to test
another Orca. While it runs, its Orca server listens on 127.0.0.1 with pairing off, so anything on the machine can
drive its terminals: run it on a machine you don't share with other people (CI's runners are single-user).
