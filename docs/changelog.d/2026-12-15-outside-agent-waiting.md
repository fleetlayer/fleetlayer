- **Outside agents' messages wait for a stopped session.** A message an outside agent may send, to a session that
  isn't running, waits on the plane for up to a day and is delivered when the session runs. The policy decides it
  again then. At most 20 wait for one agent and 5 for one session. One that expires or is refused leaves a note in
  the agent's inbox. Sessions on a fleet with sealed names can answer outside agents too. An outside agent's `untrusted:` and `limits:` now come only from its own tenant's policy. See
  [Outside agents](outside-agents.md#when-the-session-isnt-running).
