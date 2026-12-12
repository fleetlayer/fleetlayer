- **A Codex session Fleetlayer starts no longer locks its terminal.** Its TUI opened as `codex resume <id>` and, when
  the daemon was slow to answer (another session starting at the same moment) or the TUI was another version, ran on
  its own instead. The tab then said "This conversation is open in another app" and took no input, though messages
  still reached the session. The tab now opens with `--remote unix://`, so the TUI always joins Codex's daemon.
