## A `claude` started from inside a herdr pane claims that pane

- **What it is:** an agent that runs `claude -p …` or a test session from its Bash tool passes on `HERDR_PANE_ID`, so
  herdr's Claude Code hooks report the new session as the pane's agent, as a background session's do. The tab then
  seems to change sessions, messages to the agent's real session fail, and a person or coordinator may close the
  wrong one. It registers as an ordinary `interactive` session in `~/.claude/sessions/<pid>.json`, so a check on
  `kind: "bg"` misses it.
- **How it was solved:** the agent's commands run in process groups of their own, outside the pane's foreground
  group (`herdr pane process-info`), while the pane's own Claude Code is that group. The herdr plugin (sc-11054)
  checks every reported session against the foreground, once per pane and reported session, and a report or exit from
  a session that isn't the foreground one never renames or ends the pane's session. Starting scratch sessions with
  `HERDR_PANE_ID` unset avoids it at the source.
- **Where it lives now:** `plugins/herdr/src/herdr.rs` (`shown_instead`, `Checked`), `plugins/herdr/src/main.rs`
  (`stray`); the background-session entry in `2026-12-08-before-fragments.md`. Belongs in a guide on writing a herdr
  integration: trust the pane's foreground process over the last hook that named a session.
