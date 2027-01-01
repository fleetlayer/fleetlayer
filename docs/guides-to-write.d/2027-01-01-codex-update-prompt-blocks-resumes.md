## Codex's update prompt stops an unattended resume

**What it is:** Codex checks npm for a newer release as it starts, and when there is one it shows "Update available"
with Update now, Skip and Skip until next version. A resume nobody watches sits on that menu. On 31 Dec 2026 a resumed
Codex session waited there for 16 hours. It showed as blocked, the person was told about a prompt nothing could read,
and the messages sent to it went nowhere.

**How it was solved (sc-13257, sc-13495):** every start, resume and restart the node makes passes
`-c check_for_update_on_startup=false`, for that run only. A resume made by something else (a session manager
restoring its panes after a restart) doesn't get it, so a machine whose agents run unattended sets
`check_for_update_on_startup = false` in `~/.codex/config.toml`. Codex still updates through `codex update` and its
daemon's own updates.

A second footgun from the same incident: Codex runs SessionStart hooks inside its shared app-server daemon, so a
hook's environment (`HERDR_PANE_ID`, a terminal's variables) is the daemon's, the pane that started the daemon, not
the pane the session is in. A tool that places sessions by a hook's environment gives them the wrong pane. Fleetlayer's
Codex plugin never does: it leaves the daemon's processes out and matches a served session by its TUI's `codex resume
<id>` command line. herdr is fixing its own hook.

**Where it lives now:** `start_args` in `crates/fleetlayer-node/src/start.rs`, `plugins/harness/src/codex_local.rs`, and
the start-up screens part of `docs/harnesses.md`. A guide on running Codex unattended should carry both.
