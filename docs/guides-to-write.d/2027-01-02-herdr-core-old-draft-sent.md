## A message to a herdr-core terminal could send an old draft along with it

**What it is:** herdr-core's `terminal.send` waits while a person has an unsent draft, but for at most 60 seconds after
their last key. Then it pastes the message and presses Enter. Half a prompt left in the input box for longer than that
went to the agent with the message stuck on the end.

**How it was solved:** the herdr-core plugin no longer types messages with `terminal.send`. It reads the screen
(`terminal.read`) and presses keys for the node, by joining the terminal's stream passively at its own size. The node
then holds a message until the input box is empty, as in herdr, tmux and Rex (sc-13524).

**Where it lives now:** the Messages part of `docs/plugins/herdr-core.md`, and "Typing a message in" in
`docs/harnesses.md`. It belongs in the session managers guide.
