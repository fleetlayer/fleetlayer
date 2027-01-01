## Agents in herdr-core terminals don't show up in the fleet

**What it is:** some desktop apps start their terminals in herdr-core (`hc`), a terminal
runtime whose terminals outlive their window, instead of in herdr, tmux or Rex. A node with only those session
manager plugins lists none of the agents running there, so they get no messages, no status and no attach. Nothing
warns about it: the sessions just aren't there.

**How it was solved (sc-9473):** the `fleetlayer-herdr-core` plugin talks to the core's Unix socket (JSON-RPC, one
message per line) and follows its event stream. Gotchas: the socket's place depends on `HC_SOCKET`, herdr-core's
`config.toml`, `XDG_RUNTIME_DIR` and `HC_SESSION`, and a node's service may not see the variables a shell sets, so a
non-default session needs `socket:` in the plugin's config. The core starts only when something needs it, so "no
core" is a normal state to report calmly, not an error. The core restarts on update while its terminals keep running,
so the plugin reconnects at once before counting any session as ended. An event stream that falls behind gets a
`missed` snapshot, and events at or below its `seq` must be dropped. herdr-core lists the terminals of machines it
added (`box/t7`) in the same stream; the plugin leaves those to each machine's own node.

**Where it lives now:** `plugins/herdr-core/`, and `docs/plugins/herdr-core.md`. The session managers guide
(`docs/guides/session-managers.md`) links it, and could gain a section on running herdr-core beside another manager.
