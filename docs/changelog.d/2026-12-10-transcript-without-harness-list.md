- **A session only its session manager lists still has its transcript read.** A Claude Code session too old for the
  Claude Code plugin to list it (no messaging socket in its registration) was still listed by herdr, so it showed in
  the fleet, but `fleetlayer transcript` and subagent reads refused it ("has no harness plugin that knows its
  transcript") until the session was restarted on a newer Claude Code. The node now asks its harness plugins for that
  session's transcript by its ID, as it already did for a session that had ended (sc-11938).
