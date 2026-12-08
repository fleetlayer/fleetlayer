---
name: fleetlayer-terminal
description: What Fleetlayer shows in Claude Code's terminal, above the prompt: the person's questions waiting in this session and the others, which they answer there. Use when a message says a question of yours was answered "from this session's terminal" or "from the terminal of" another session, when the person asks about the question card or the "questions waiting in other sessions" line, or when that band shows a Fleetlayer problem.
---

# Questions in the terminal

This folder is also a Claude Code plugin (`fleetlayer-terminal`), installed with the skills. While it's loaded, the
band above the prompt shows what waits for the person:

- **This session's question** (one asked with `fleetlayer ask`) as a card: its options on number keys (a digit in an
  empty prompt picks one), a box for their own words, and `n of m` when the form has several questions.
- **`x` dismisses** the question in the card for everyone (pressed twice): it leaves every screen, and its asker is
  told who dismissed it.
- **A question whose session has ended** stays, marked "This session has ended: answering resumes it." Answering it
  resumes that session with the answer as its first prompt; the band shows the note that says so.
- **One line under it**, "N questions waiting in other sessions". `o` (with the band focused: ctrl+x tab) opens the
  list by session; picking one shows it in the card, answered the same way, and `b` goes back.

The list comes from `fleetlayer ask pending --follow --json`, which the control plane wakes on each change: no
polling. An answer goes with `fleetlayer ask answer` (a dismissal with `fleetlayer ask answer <session> <id> --dismiss`), as
from the terminal's own session, so it's taken where that
session may message the asking one. The asking session hears it as "answered by <the machine's owner> from this
session's terminal" (or "from the terminal of <tab>@<node>").

For you, the agent:

- Ask with `fleetlayer ask` as before (the `fleetlayer-questions` skill): the person may now answer from any terminal
  as well as their phone and the dashboard.
- Your question outlives your session: if you end before it's answered, it stays open, and its answer resumes you
  with the answer as your first prompt. Withdraw it (`fleetlayer ask cancel <id>`) when it no longer matters. A
  person may dismiss it instead of answering: you're told who did.
- A question is never how to get the person's approval for something risky: anything that needs their own Touch ID,
  Face ID or passkey is an approval (`docs/approvals.md`), which no terminal can give.
- When the band says "Fleetlayer: …", the node or the control plane can't be reached; `fleetlayer status` says why.
