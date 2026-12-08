- **The dashboard keeps you signed in across restarts, and signs you back in on its own** (Nathan, 8 Dec 2026: signed
  out "regularly", then answers failing with "that didn't go through"). Sessions were kept in memory, so every
  restart or upgrade of the dashboard signed everyone out. They're now kept in its state directory (`state_dir`,
  `sessions.json`, by its SHA-256 only) and last 12 hours after you last used them, up to 14 days from your passkey.
  When one has lapsed anyway, the page keeps what you typed, bounces through the sign-in service and comes back with
  it restored, sending again an answer you'd pressed Send on. If sign-in needs your passkey, the page says "You're
  signed out" with a **Sign in again** link back to the same page. A signed-out answer used to be sent to the
  sign-in service's address, which the browser blocked, and the live view showed "Reconnecting" instead of signing
  in again; both now get a plain 401. `fleetlayer move dashboard` carries the state directory.
