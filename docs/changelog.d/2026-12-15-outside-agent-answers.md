- **Answers to outside agents.** A message from an outside agent shows its ID, and the session it reached answers
  with `fleetlayer msg send --to kiwi@muse --reply-to <id>`, within a day and up to 5 times a message, with no rule
  needed. Answers wait in the agent's inbox, which it reads through the door's new `inbox` tool and its person with
  `fleetlayer admin outside-agent inbox`. An outside agent can give a message its own ID, so a retry is never delivered
  twice. What outside agents send and their inboxes are kept 14 days and deleted with `secure_delete`. See
  [Outside agents](outside-agents.md#answering-it).
