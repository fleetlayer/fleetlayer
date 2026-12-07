# Contributing to Fleetlayer

Thanks for helping. Most changes to Fleetlayer are made by agents directed by people, and these notes are written for
both.

- **Read [AGENTS.md](AGENTS.md) first.** It holds the rules the code follows (plugins are separate processes, the
  control plane holds no credentials, every component can move, everything in the background is monitored) and the
  rules for borrowed code.
- **A plugin before a core change.** A plugin needs no fork and no pull request: see [the plugin
  protocol](docs/protocol.md). Change the core when a plugin can't do it.
- **One change per pull request,** saying what problem it solves and how it was tested. CI runs `cargo clippy --workspace
  --all-targets -- -D warnings`, `cargo test --workspace` and `scripts/lint` (workflows, spelling, secrets, shell
  scripts, Dockerfiles, JavaScript and dependencies, with the tools in `mise.toml`). It doesn't check formatting: `mise install &&
  lefthook install` sets up the git hook that formats what you commit.
- **Main has a merge queue.** Nothing is pushed to main: a maintainer adds your pull request to the queue, which
  tests it on top of the changes ahead of it and squashes it into one commit, titled with the pull request's title.
  A changelog entry goes in a file of its own in `docs/changelog.d/` (its README says how).
- **Docs in the same change.** `docs/` is the website (fleetlayer.ai). A new doc starts with a `# Title` line and gets
  an entry in `site/site.config.mjs`. A setup step or footgun others will hit goes into a file of its own in
  `docs/guides-to-write.d/` (its README says how).
- **Public-safe.** No hostnames, tokens, private repository names, customer data or anything from private notes.
- **No GPL or AGPL code,** not even a snippet. Apache 2.0 and MIT code can be borrowed with its notice kept and an
  entry in [NOTICE](NOTICE).

## Changing how a person's message reaches a session

Typing a person's words into a live agent's terminal is the most fragile path in Fleetlayer: a prompt can draw, a
turn can end, someone can be typing, all in the moment between two keys. Unit tests (`act::live_tests` in
`fleetlayer-node`) cover each case against a scripted screen; before changing this path, also run `scripts/say-rig`
on a machine with a node, herdr and Claude Code. It starts a disposable session, sends messages the way the phone
does at the worst moments (two messages just as a turn ends, during a long step, behind a person's draft, while a
question form shows, with the tab focused) and fails if any message is lost, arrives twice or out of order. Its
header says how to set up the person and token it speaks as.

## Add your plugin to the directory

A plugin of your own needs no fork of Fleetlayer and no change here: it's a separate program the node starts. To list
it in the [plugin directory](https://fleetlayer.ai/docs/directory/), open a pull request that adds one file,
`plugins-directory/<name>.yaml`. [plugins-directory/README.md](plugins-directory/README.md) lists the fields, and CI
checks them. Any open-source or source-available licence is listed; copyleft and proprietary ones are marked on the page.

## Licence

Fleetlayer is licensed under the [Apache License 2.0](LICENSE), and contributions are accepted under the same
licence.

To run your own build of Fleetlayer while a change is in review (or forever), see [Make it
yours](https://fleetlayer.ai/docs/guides/make-it-yours/).
