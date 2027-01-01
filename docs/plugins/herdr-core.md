# fleetlayer-herdr-core

The session manager plugin for herdr-core (`hc`), a terminal runtime for coding agents. Its
terminals keep running after you close the window that shows them. Several desktop apps start
their terminals in herdr-core, and so does `hc run`. This plugin puts the Claude Code, Codex and other agents in those
terminals in the fleet. They get their status and messages, sessions can be started and closed from anywhere in the
fleet, and `fleetlayer attach` works on their terminals.

It talks to herdr-core over the core's own socket, with the API that `hc schema` describes. It never takes a terminal
over, so the apps you use with herdr-core keep working as before. [herdr](https://herdr.dev) itself has a plugin of its own,
`fleetlayer-herdr`.

## Setup

Install herdr-core (`curl -fsSL https://releases.herdr.dev/core/install.sh | sh`), then add the plugin to
`node.yaml`. `fleetlayer up` adds it on a fresh setup when it finds herdr-core, and `fleetlayer up --add herdr-core`
adds it to a `node.yaml` written before.

```yaml
plugins:
  - name: herdr-core
    command: fleetlayer-herdr-core
    # config:
    #   socket: /run/user/1000/herdr-core/default.sock  # herdr-core's socket (default: found as hc finds it)
    #   claude_dir: ~/.claude                           # where Claude Code keeps its session registry
```

Without `socket`, the plugin finds the socket the way `hc` does. It takes `HC_SOCKET` first, then the `socket`
setting in herdr-core's `config.toml`. Otherwise it uses `<session>.sock` in `$XDG_RUNTIME_DIR/herdr-core/`, in
`/run/user/<uid>/herdr-core/`, or in herdr-core's state folder, with the session from `HC_SESSION` (`default` when
it's unset). The node's service may not see the variables your shell sets, so set `socket` when you use a
session other than `default` or a socket of your own.

The plugin never starts a core. herdr-core starts one when something first needs it, so a machine may have no core
running for a while. The plugin then has no sessions to list, and the node stays healthy. Its status says so
("herdr-core isn't running; its sessions will be listed when it starts"). The plugin tries again with a growing pause
(at most 30 seconds), and the sessions appear once the core starts. A core that restarts for an update keeps its
terminals running, and the plugin picks them up again without reporting them as ended.

Run it beside the Claude Code plugin (`fleetlayer-claude-code`). Messages to Claude Code then arrive through Claude
Code's own messaging channel, labelled with who sent them. This plugin types a message in only for agents that have no
channel of their own (Codex, for instance).

## What it does

- **Sessions.** Each of this machine's live terminals whose foreground program is an agent is a session. The plugin
  recognises the agent by the program's name, or by the script an interpreter runs (`node …/codex.js`), or by the app
  named in its status reports. A shell, an editor or a build isn't a session. A Claude Code session is known by its own
  session ID, read from Claude Code's session registry. Other agents go by their terminal (`@t7`) until a harness
  plugin names them. The session's name in the fleet is the tab Fleetlayer opened it as, else the terminal's name,
  else the title the agent gave its terminal (Claude Code's is its conversation's title), else its address.
- **Other machines.** herdr-core can add other machines, and lists their terminals as `box/t7`. This plugin leaves
  those out: a session belongs to the machine it runs on, and that machine's own node lists it.
- **Status.** From the program status reports (OSC 7501) the agent sends: `working`, `idle`, `done`, and `blocked`
  when it waits on a person (a permission prompt, a question). A blocked record anywhere in the terminal makes the
  session blocked, and a failed run (`error`) reads as `done`. The time of the change is herdr-core's own. An agent
  that sends no reports shows `unknown`. Changes arrive on herdr-core's event stream, without polling. When the stream
  falls behind, herdr-core sends a fresh snapshot, and the plugin settles every session against it.
- **Messages.** The node types a message in itself, as it does in herdr and tmux: it reads the input box and holds
  the message while a person's draft or a prompt is there, however long that is ([Typing a message
  in](../harnesses.md#typing-a-message-in)). The plugin reads the screen with `terminal.read` and types by joining
  the terminal's stream passively, at the terminal's own size, then leaving. It doesn't use `terminal.send` for
  messages, since that waits for a draft only until 60 seconds after the last key and then sends the draft too.
  Only the first prompt of a session it started goes in with `terminal.send`, into a terminal nobody has typed in.
- **Starting and closing.** `fleetlayer session start` runs the agent in a new terminal (`terminal.run`) in the
  session's folder, with the session's variables, and labels it `fleetlayer.tab=<tab>`. The terminal has no parent,
  so it keeps running whoever asked for it. The plugin then waits until the agent reports that it's at rest (up to a
  minute) and sends the first prompt. Closing a session ends its terminal (`terminal.kill`). Interrupting presses the
  agent's stop key (`terminal.interrupt`: Esc for a program that reports its status, else Ctrl+C).
- **Terminals.** `fleetlayer attach` streams the terminal with herdr-core's own attach stream, so you see the
  program's output as it comes. Observe mode attaches as an observer, which never types or resizes. Input mode (a
  watcher typing, as through herdr-fleet) joins passively at the terminal's own size, so typing never resizes it.
  Control mode attaches at your size and also passes on raw input and resizes. Scrollback reads come from
  `terminal.read`.

## Security

herdr-core has no access control of its own: any program of the same Unix user that reaches its socket can run
commands and drive every terminal. The plugin is one of those programs. It sees every terminal on its user's core
(labels, the program and folder in each, the screen when you attach). It types into a terminal only to deliver a
message or a first prompt, to interrupt, or when someone attaches without `--observe`, under the access policy. It
never starts a core.

## Testing it

The crate's tests run the plugin against a fake core on a Unix socket, which answers with records shaped as
herdr-core's published schema. They cover listing, status changes, a terminal finishing, a `missed` snapshot,
delivery, starting and closing a session, and a core that starts after the plugin. Run them with `cargo test -p
fleetlayer-herdr-core` (on a build server: `scripts/on-dev test`).
