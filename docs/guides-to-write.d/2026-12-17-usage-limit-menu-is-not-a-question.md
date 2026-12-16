## When every Claude account runs out, each session's usage-limit menu looks like a question for you

- **What it is:** Claude Code stops a session at its usage limit on a menu that asks "What do you want to do?". To
  anything reading the screen, that's a question waiting on the person. On one fleet with every account spent, 17
  sessions became 17 Needs you items and 17 phone notifications at once, with nothing to decide. A coordinator agent
  that messaged one of them was refused with "waiting on its person", and passed that on to the person as a question.
- **How it was solved:** the menu is recognised by its ID and shown as its own state. It's no Needs you item and
  sends no notification. The dashboard and the phone show one line ("Claude usage is back at 12:00, in 9 hours. 17
  sessions are waiting for it.") and mark each session "Out of usage". Agents see the session as `limited` in
  `fleetlayer fleet`, and a message to it is refused with "stopped at its usage limit"; `--queue` leaves it for when
  the session carries on. The node retries waiting sessions every five minutes. (sc-12808, sc-13011)
- **Where it lives now:** docs/usage.md ("When every account is spent"), docs/guides/blocked-sessions.md, the
  fleetlayer skill. It belongs in a guide on running many agents on a few subscriptions: what happens when they all
  run out, and how agents should read a stopped session.
