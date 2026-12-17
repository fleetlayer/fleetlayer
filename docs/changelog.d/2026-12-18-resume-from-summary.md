- **Resuming a long Claude Code session no longer stops at its "Resume from summary" menu** (sc-13319). Claude Code
  asks how to resume a session that's days old and holds many tokens. `fleetlayer session resume` used to fail there
  and leave the tab waiting on the menu, so its `--prompt` never went in, and the same went for scheduled resumes. The
  start now picks "Resume from summary" and delivers the prompt once the session takes input. If the menu ever reads
  differently, the start says it stopped there.
