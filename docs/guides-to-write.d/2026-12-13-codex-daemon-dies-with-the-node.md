## Codex terminals stop on "Automatic reconnect failed" after the node restarts

**What it is:** from version 0.172, a plain `codex` terminal is a client of a shared per-user app-server daemon. When
Fleetlayer's Codex plugin was the first to need that daemon, it started it with `codex app-server daemon start`. The
daemon forks away from its parent, but it stays in the cgroup of the systemd user service that started it, so it ended
with each restart of `fleetlayer-node.service`. On a box that deploys every commit, that's every half hour or so. The
Codex terminals stayed open, showing "Automatic reconnect failed … press Ctrl+R to retry". Their sessions dropped out
of Fleetlayer's list, and a message to one was refused with "no messaging channel now". A Codex terminal started by
hand before the daemon existed runs its agent in-process and was untouched, which made the failure look random.

**How it was solved:** the same way as tmux's server (sc-9353). When the plugin runs in a systemd user service, it
starts the daemon with `systemd-run --user --scope --collect --unit fleetlayer-codex-daemon-<pid> -- codex app-server
daemon start`. If that fails, it starts the daemon as before and logs that a restart will end it. The cgroup helpers
moved to `fleetlayer-plugin` (`scope.rs`), so a plugin that starts a server reuses them. The rule from sc-9353 still
stands: anything a node or a plugin starts that should outlive it needs this.

**Where it lives now:** `plugins/harness/src/main.rs` (`codex_daemon`), `crates/fleetlayer-plugin/src/scope.rs`,
`docs/plugins/codex.md`. It belongs in a guide on running Codex sessions under Fleetlayer, and in one on services and
the processes they start.
