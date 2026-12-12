- **New Session says why a machine can't start a session.** A machine with no agent installed used to leave New
  Session with an empty list and no hint. `GET /v1/sessions/start` now lists such machines under `unavailable`, each
  with what to do: install Claude Code or Codex there, then `fleetlayer up --add claude-code`. The dashboard shows
  it, and so does the phone app (sc-12513). `fleetlayer up` on a machine without an agent ends with the same line.
