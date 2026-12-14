- **Moves by the account rotation now show on the `session.status` channel.** When a session reaches its account's
  usage limit, its node closes it and resumes it on an account with room. A `session.moved` event now records that
  move. The event credits the account rotation, never a session.
