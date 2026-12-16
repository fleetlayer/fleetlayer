- **An agent that runs outside any terminal can be a session (sc-8177).** A hosted assistant with a shell of its own
  joins the fleet through the new inbox plugin (`fleetlayer-inbox`). Messages, events and its person's words wait in
  its inbox. It reads them with `fleetlayer inbox --follow`, run in the background, and says how it is and what it did
  with `fleetlayer inbox report`. Every other command works as for any session. See
  [Agents that read their own messages](plugins/inbox.md).
