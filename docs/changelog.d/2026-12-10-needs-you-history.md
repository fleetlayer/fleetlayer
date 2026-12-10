- **What you answered stays.** Every question, task, page, prompt and approval a person deals with on Needs you is
  kept in their history for good, with what was asked and what they said (`GET /v1/todo/done`), and a follow-up from
  any of it reaches that session in their words, resuming it as them when it has ended
  (`POST /v1/todo/done/<id>/note`). `fleetlayer todo done` lists the machine owner's answers to that machine's
  sessions. On a fleet that seals, the control plane keeps only that it happened, never the words.
