- **A Codex session's input box is read, as a Claude Code session's is.** Its `input` was always "unknown", so apps
  couldn't tell when someone had typed into a Codex terminal and not sent it, and closing the session threw that text
  away. The node now reads Codex's box (`empty` or `draft`) about every 15 seconds, and a close refuses over a draft,
  as it does for Claude Code.
