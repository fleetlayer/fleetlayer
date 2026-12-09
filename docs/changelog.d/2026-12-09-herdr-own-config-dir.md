- **A Claude Code session with its own config folder is listed once.** A session started with `CLAUDE_CONFIG_DIR`
  pointing somewhere else showed twice on a herdr node: by its session ID, and as a bare pane, because herdr couldn't
  read its ID. The herdr plugin now names such a pane by the Claude Code session in its foreground, from Claude
  Code's session registry, when that folder's `sessions/` is linked to the default one (`~/.claude/sessions`).
