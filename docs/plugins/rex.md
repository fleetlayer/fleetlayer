# fleetlayer-rex

The session manager plugin for [Rex](https://www.superlogical.com/rex/docs), Superlogical's terminal and session
manager. It puts the Claude Code, Codex and other agents running in your Rex terminals in the fleet: with their
status, messages and webhooks, sessions started and closed from anywhere in the fleet, and `fleetlayer attach` on
their terminals. [Fleetlayer and Rex](../rex.md) explains how the two fit.

It uses only Rex's public command line and server API (`rex api call`, `rex events`, `rex new`), and never takes a
session over: you keep using Rex's apps on your Mac and phone as before.

## Setup

Install Rex ([Superlogical's install docs](https://www.superlogical.com/rex/docs/installation)), then add the plugin to
`node.yaml`. `fleetlayer up` adds it for you on a fresh setup when it finds Rex,
and `fleetlayer up --add rex` adds it to a `node.yaml` written before Rex was installed.

On a Mac, Rex.app puts no `rex` on your PATH: its CLI lives inside the server bundle the app installs, at
`~/Library/Application Support/com.superlogical.rex/RexServer/Versions/Current/Rex Server.app/Contents/MacOS/rex`.
`fleetlayer up` looks there when PATH has no `rex`. Give that full path as `program` when you add the plugin by hand
(`Versions/Current` follows Rex's own updates).

```yaml
plugins:
  - name: rex
    command: fleetlayer-rex
    config:
      program: /usr/local/bin/rex   # the full path, so a service PATH can't hide it (default: rex)
      # server: ssh://build.example.com  # another Rex server, as `rex -S` takes it (default: your own)
      # claude_dir: ~/.claude            # where Claude Code keeps its session registry
```

The plugin talks to the Rex server of the node's Unix user, and never starts one. While Rex is closed it simply has
no sessions to list, and the node stays healthy: quitting Rex isn't a fault. The plugin's status says so ("Rex isn't
open; its sessions will be listed when it opens"), and its sessions come back when you open Rex again. A Rex that's
running but doesn't answer still shows as a failing plugin in `fleetlayer status`, and so does a missing server on
another machine (`server:`), which runs there as a service.

Run it beside the Claude Code plugin (`fleetlayer-claude-code`): messages to Claude Code then arrive through Claude
Code's own messaging channel, labelled with who sent them. A message is typed into a terminal only for an agent with
no channel of its own, and only the way herdr's sessions get one (below).

## What it does

- **Sessions.** Each terminal block whose program is an agent is a session. Rex's apps show a Rex session as a
  heading over its windows, the tabs, so the plugin names them the same way herdr's are: the Rex session is the
  session's workspace, and its window is its tab, the session's name in the fleet (`planning@laptop`). A window you
  gave a label goes by that label (`<window>/<pane>` for each agent when it runs several, after the pane's label).
  A window with no label of its own goes by the title the agent gave its terminal, as Rex's apps show it (Claude
  Code's is its conversation's title, without the status glyph), and the session follows when the agent retitles
  it. With neither, it goes by the Rex session's label (`<session>/<pane>` when the session runs several agents). A
  Claude Code session is known by its own session ID, read from Claude Code's session registry (a session that parked
  its conversation as a background job shows that job, so the terminal goes by the job's ID); other agents go by
  their terminal (`@block:<id>`) until a harness plugin names them.
- **Status.** From the program status reports (OSC 7501) the agent sends: `working`, `idle`, `done`, and `blocked`
  when it waits on a person (a permission prompt, a question). A blocked record anywhere in the terminal makes the
  session blocked; a failed run (`error`) reads as `done`. Claude Code sends these reports itself. An agent that sends
  none shows `unknown`. Changes arrive from `rex events`, without polling.
- **Messages.** The node types a message in itself, through this plugin's keys and screen: only into an input box it
  can read (Claude Code's, the Antigravity CLI's), only when that box reads empty with no menu or prompt over it, and
  Return only once the box reads back exactly the message. So a message never lands in what the person is halfway
  through writing. One that can't go in yet is held until the box is empty. An agent whose box the node can't read
  gets messages only through its harness plugin's channel.
- **Starting and closing.** `fleetlayer session start` opens a new Rex session whose session and window both take
  the tab's name (`rex new <tab> --window <tab> --cwd <dir> -- <agent>`), so it keeps that name whatever title the
  agent gives its terminal, waits until the agent reports it's at rest (up to a minute), then types the first prompt. Closing a
  session closes its terminal, and the Rex session with it when that was its last terminal. Interrupting presses Esc.
- **Terminals.** `fleetlayer attach` reads the screen with Rex's `format` method a few times a second and sends what
  changed; in control mode it types with `write` and asks Rex to resize. In input mode (a watcher typing, as through
  herdr-fleet) it types keys and pastes without resizing; scrollback reads come from `format` too. Rex streams terminals over a data connection
  whose wire format isn't published, so the plugin reads the screen instead: fine for watching and stepping in, slower
  than a native stream.
- **Who's watching.** A session shows `humanAttached` when one of Rex's apps (Mac, phone, Windows) is attached to it.

## Security

It sees every session on its user's Rex server (labels, the program and folder in each terminal, the screen when you
attach) and types into a terminal only to deliver a message (through the node's check of the input box) or a first prompt, press Esc to interrupt, or when someone
attaches without `--observe`, under the access policy. It runs `rex` with argv, never through a shell, and passes
`--autostart=false` so it never starts a server.

## Testing it

`plugins/rex/e2e/run <rex> <fleetlayer-rex>` checks the plugin end to end against a real Rex server: listing and
status, a refused message to a blocked agent, delivery, starting a session with a first prompt, `fleetlayer attach`,
status changes from `rex events`, and closing. It runs in a throwaway sandbox (its own HOME, XDG folders and runtime
folder, a cleared environment, a fake agent in place of Claude Code, the real home read-only where Linux allows it)
and checks afterwards that the real home is untouched. It never downloads or installs anything: download Rex's release
yourself.
