# fleetlayer-orca

The session manager plugin for [Orca](https://orca.dev), the agent IDE. Keep working in Orca as you do now: the
Claude Code, Codex and other agents in Orca's terminals join your fleet, with their status, messages from any session
by name, and close and interrupt from anywhere. [Fleetlayer and Orca](../orca.md) explains how the two fit.

It talks to the running Orca over the same local socket Orca's own command line uses, and never takes a session over.

## Setup

Run Orca as usual: the desktop app, or `orca serve` on a machine with no screen. Then add the plugin to `node.yaml`:

```yaml
plugins:
  - name: orca
    command: fleetlayer-orca
    config:
      # user_data: ~/.config/orca   # Orca's profile folder (default: Orca's own, or $ORCA_USER_DATA_PATH)
      # claude_dir: ~/.claude       # where Claude Code keeps its session registry
```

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
  terminal. Other agents go by their terminal (`@term_…`).
- **Status.** From the status Orca keeps for each agent: `working`, `done` when it finished a turn, and `blocked` when
  it waits on you (a permission prompt, or a question it asked). Orca's local socket doesn't send changes, so the
  plugin reads them every 2 seconds while an agent works or waits on you, every 5 seconds when all is quiet, and every
  15 seconds while Orca isn't running.
- **Messages.** Pasted into the terminal as one prompt, then Return. Orca holds Return back if a dialog is on the
  screen, and the plugin reports that delivery as failed rather than leaving your message half-sent. A message
  to a blocked agent is refused ("it's waiting on a person") rather than typed into its prompt.
- **Closing and interrupting.** Closing a session closes its Orca terminal. Interrupting presses Esc.

Not yet: starting and resuming sessions in Orca from the fleet, and `fleetlayer attach` on Orca's terminals. Agents on
paired Orca servers aren't listed: the plugin reads the Orca on its own machine (which includes the agents it runs on
SSH hosts). Put a node beside each Orca server instead.

## Approvals and Orca's permission settings

Orca starts agents with their permission-bypass flag (`--dangerously-skip-permissions` for Claude Code) unless you
change **Agent permissions** in Orca's settings. Sessions you start in Orca follow that setting. Fleetlayer shows a
permission prompt only when the agent asks one, so with bypass on there's nothing to approve.

Orca adds Claude Code hooks to `~/.claude/settings.json`, among them a `PermissionRequest` hook. Claude Code switches
off `CLAUDE_CODE_EVEN_MORE_DANGEROUSLY_SKIP_PERMISSIONS` in every session whose settings carry a `PermissionRequest`
hook, inside Orca or not. Fleetlayer installs no such hook, and never removes Orca's. The plugin's status shows
`orcaPermissionRequestHook: true` when that hook is there (`fleetlayer readings plugin.status`), so you know why the
setting has no effect.

## Health

The plugin reports how it's doing every minute or so (`fleetlayer status`): Orca running or not, how many agents it
sees, and any hosts Orca knows of but doesn't list here. A running Orca whose sessions it can't read (a changed answer
after an Orca update, a refused token) shows the plugin as failing, with the reason.

## Security

It sees every agent terminal in its user's Orca (the worktree, the folder, the agent and its status) and types into a
terminal only to deliver a message, or to press Esc when someone interrupts the session, under the access policy. It
reads Orca's token from the runtime file each time it calls, and never writes Orca's files or Claude Code's settings.
