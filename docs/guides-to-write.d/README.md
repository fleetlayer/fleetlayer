# Guides to write

Every setup step, footgun or design reason others will hit goes here in the same change: what it is, how it was
solved, and where the knowledge lives now. These become Fleetlayer's guides. They cover the whole journey of running a
fleet of agents, not only Fleetlayer itself: Claude Code's permissions and hooks, accounts and sign-ins, session
managers, machines that sleep.

One file per entry, so two pull requests never write to the same file (one list did, and kept knocking pull requests
out of the merge queue):

- **Named** `<YYYY-MM-DD>-<slug>.md`: the day you write it, and a few words in lowercase with hyphens
  (`2026-12-08-private-ca-for-the-link.md`). `scripts/lint guides` checks the names.
- **Starting** with a `## ` heading that names the problem as a reader would meet it, then:
  - **What it is:** the problem, and how it shows itself (the error message, the symptom).
  - **How it was solved:** the fix, with its settings and gotchas.
  - **Where it lives now:** the code, the doc page or the skill that holds it, and the guide it should become.
- **Public-safe,** like everything in this repository: no hostnames, tokens, private repository names or people's
  names.

`2026-12-08-before-fragments.md` holds every entry written before the split, and is frozen. A branch that added to
the old `docs/guides-to-write.md` rebases without a conflict, and git carries its entry into that file; `scripts/lint
guides` fails then, and the entry moves into a file of its own.
