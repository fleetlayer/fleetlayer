## A Codex session reads as done mid-turn

- **What:** a terminal multiplexer that guesses an agent's state from the screen (herdr does) can read Codex 0.178 as
  done right after its first message, while the turn is still running tools. Anything waiting for "done" (a parent
  session, a script) then moves on too early.
- **How it was solved:** (17 Dec 2026, sc-13257) Fleetlayer's Codex plugin follows each thread over Codex's
  app-server, which reports `thread/status/changed` with the turn's real state. The node now lets that status win
  over the pane's reading, except for a prompt the pane shows. A first fix, waiting 3 seconds before reporting idle
  between Codex's chained turns, didn't help: that status was never used while a pane showed the session.
- **How it was found:** the session's own rollout showed one unbroken turn from start to finish, so the "done" came
  from outside Codex. The node's merge took the pane's status whenever a session manager showed the session.
- **Where it lives now:** `crates/fleetlayer-node/src/sessions.rs` (`harness_over_screen`), `docs/plugins/codex.md`.
