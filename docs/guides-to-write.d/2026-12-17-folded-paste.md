## Claude Code folds a long typed line into a paste pill

- **What:** typing a long line into Claude Code through a terminal multiplexer (tmux, herdr) can arrive in pieces.
  Claude Code takes the first pieces as a paste and shows them as `[Pasted text #10]`, then shows the rest as typed
  text: `[Pasted text #10]to a corner and then click the pile of leaves`. Anything that reads the box back to decide
  whether to press Enter sees text that doesn't match and stops, leaving the message unsent.
- **How it was solved:** (17 Dec 2026, sc-13270) a read-back counts one or more bare pills followed by the end of
  the line, letter for letter, as the whole line. A pill with a count (`+3 lines`, `1542 chars`) is a real paste and
  never counts this way.
- **Footgun, clearing the line:** on Claude Code 2.1.348, `ctrl+l` (`chat:clearInput`) leaves the input line as it
  is, and `ctrl+c` stops a working agent. `ctrl+u` takes the text before the cursor on its line, a pill included, and
  never stops the agent: press it until the line reads empty (one press a line).
- **Where it lives now:** `crates/fleetlayer-node/src/act/readback.rs` (`first_shown`), `act.rs` (`press_clear`),
  `docs/protocol.md`.
