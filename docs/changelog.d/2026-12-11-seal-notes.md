- **Needs you's follow-ups from the dashboard are sealed** (sc-12455). The dashboard writes the whole follow-up and
  seals it to the session's machine. The fleet's server passes it on unread, and serves the words a note starts with
  (`notePrefix`, `followUpPrefix`) so a sealed one reads as before. A follow-up to a session that has ended asks
  before resuming it, since the words that start a session aren't sealed. The Fleetlayer app seals its notes the same
  way in a coming release.
- **The dashboard and pages never fall back to the clear for a machine that takes sealed messages** (sc-12455). Their
  node remembers each machine it has sealed to. When a message there can't be sealed, nothing is sent and the reason
  shows. The dashboard's "what to do instead" message and the side panel's invite are sealed too. Pages chat waits
  for a session's ID rather than send a message unsealed.
