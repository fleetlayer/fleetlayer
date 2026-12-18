## Resuming a long Claude Code session stops at "Resume from summary or in full" (sc-13319)

- **What it is:** Claude Code asks how to resume a session that's a few days old and holds a lot of tokens ("This
  session is 3d 12h old and 330k tokens"): from a summary (its recommendation), in full, or don't ask again. Anything
  that resumes sessions unattended (a scheduler, a script, an agent) stops there, and the prompt it meant to send
  never goes in.
- **How it was solved:** the herdr plugin recognises the menu when a start stops there, presses 1 ("Resume from
  summary") and counts the start as made once the agent takes input, as it already did for a stale usage-limit menu
  (sc-9372). A reworded menu isn't pressed, but the start's error names it.
- **Where it lives now:** `plugins/herdr/src/herdr.rs` (`summary_menu`, `resume_menu`, `past_resume_menu`),
  `docs/harnesses.md`. Worth a line in a guide on resuming sessions on a schedule. Outside Fleetlayer, "Don't ask
  again" turns the question off for good.
