- **Orca's agents join the fleet (sc-10998).** The new `fleetlayer-orca` plugin lists the Claude Code, Codex and other
  agents in Orca's terminals as sessions named after their worktree, with the status Orca keeps for each, so any
  session can message them by name, and you can interrupt or close them from anywhere. Keep working in Orca as before:
  the plugin talks to the desktop app or `orca serve` over Orca's own local socket. Starting and resuming sessions in
  Orca come next ([fleetlayer-orca](plugins/orca.md)).
