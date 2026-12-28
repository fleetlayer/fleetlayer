- **A Codex session that's quiet for a day still takes messages.** The harness plugin stopped listing a Codex thread
  after 12 quiet hours, even while its terminal was open, so the session lost its messaging channel. A session
  messaged once a day by a scheduler entry failed every day. Now a thread a running Codex terminal shows stays listed.
  A session resumed through Fleetlayer has its channel at once, not after the next periodic check.
