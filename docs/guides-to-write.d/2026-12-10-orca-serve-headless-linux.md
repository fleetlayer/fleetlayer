## Running Orca with no screen on Linux, and stopping it cleanly

**What it is:** Orca's desktop app needs a desktop session, but a Linux server, a CI runner or a box for agents has none.
Orca's releases include a server-only tarball (`orca-server-linux-x64.tar.gz` and `-arm64`, with
`orca-server-sha256sums.txt`): its `bin/orca-ide serve` runs the same runtime as the app under a bundled Node, writes
`orca-runtime.json` (a Unix socket and a token) into the profile, and installs its Claude Code hooks into
`~/.claude/settings.json` like the app does. Two things catch people out. Stopping `orca serve` leaves its terminal
daemon, the terminals' shells and the agents in them running: Orca keeps terminals alive across a server restart on
purpose. And the profile, the hooks and the daemon all follow `HOME` and `XDG_CONFIG_HOME`, so a server started with a
throwaway HOME edits that HOME's Claude Code settings, not the person's.

**How it was solved:** Fleetlayer's test starts `orca serve --port <free port> --bind 127.0.0.1 --no-pairing` with a
throwaway HOME and XDG_CONFIG_HOME, waits for "Orca server ready" and the runtime file, adds a repository with
`orca-ide repo add --path`, and afterwards stops every process whose environment has that HOME (the daemon included).
An agent stand-in that runs Orca's own `~/.orca/agent-hooks/claude-hook.sh` with Claude Code's hook JSON on stdin is
seen by Orca as a Claude Code agent (its row in `worktree.ps`, with working and done states), with no Claude sign-in.
Three details make it pass for Claude Code:

- its SessionStart carries `"source": "startup"`, or Orca lists the agent only after its first prompt;
- it sets Claude Code's resting title (`✳ Claude Code`), which `terminal.wait --for tui-idle` reads;
- it runs as `claude` (`exec -a claude`), not as a shell script. Orca holds the first Enter sent to a freshly launched
  Claude Code until its input box is up and no shell is in the terminal's foreground. A process named `sh` or `bash`
  counts as a shell. After 8 seconds Orca refuses the send with `accepted: false` and no reason, and later sends go
  through. A wrapper script around `claude` that stays in the foreground would see the same refusal.

**Where it lives now:** `plugins/orca/tests/orca_serve.rs`, `scripts/fetch-orca-server` and "Testing it" in
`docs/plugins/orca.md`. It belongs in a guide on running Orca on a server for a fleet.
