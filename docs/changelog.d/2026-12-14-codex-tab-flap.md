- **A Codex tab no longer shows up twice for a moment.** The Codex plugin drops a hand-started TUI only after three
  scans in a row miss it. Before, one slow or partial `lsof` dropped it, and its tab appeared for a few seconds as a
  second session that took the tab's messages. The node now logs a warning when a new session entry has a tab that
  another running session holds. The warning names the plugin and the addresses of both entries.
