## A message to a herdr-core terminal can send an old draft along with it

**What it is:** herdr-core's `terminal.send` waits while a person has an unsent draft, but for at most 60 seconds after
their last key. Then it pastes the message and presses Enter. Half a prompt left in the input box for longer than that
goes to the agent with the message stuck on the end.

**How to avoid it:** run the agent's harness plugin, so messages arrive through its own channel and nothing is typed.
For Claude Code that's `fleetlayer-claude-code`. In herdr, tmux and Rex the node reads the input box itself and holds
the message until the box is empty. The herdr-core plugin doesn't offer the node keys and screens yet, so it can't.

**Where it lives now:** the Messages part of `docs/plugins/herdr-core.md`, and "Typing a message in" in
`docs/harnesses.md`. It belongs in the session managers guide.
