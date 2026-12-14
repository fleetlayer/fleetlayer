## Typing messages into an agent's terminal without sending the person's draft

**What it is:** an agent with no messaging channel gets messages typed into its terminal: the text, then Enter. When
the person has half written a message in that input box, the Enter sends their draft with the typed text stuck on.
It happened with a status nudge typed into an Antigravity CLI session while its person was writing.

**How it was solved:** read the input box before typing, from the screen with its styles (a grey suggestion is
drawn dim and isn't the person's text). Type nothing unless the box reads empty with no menu over it, and hold the
message until it does. After typing, read the box back and press Enter only when it holds exactly what was typed.
Otherwise take only your own text back out (backspaces, only when it's at the end of the box). Never type into a box
you can't read. Claude Code's box and the Antigravity CLI's are both drawn between two rules with a mark (`❯`, `>`)
before the text, so one reader covers both.

**Where it lives now:** `crates/fleetlayer-node/src/act/typed.rs` and the "Typing a message in" section of
docs/harnesses.md. It belongs in a guide on running agents in terminals you also type into.
