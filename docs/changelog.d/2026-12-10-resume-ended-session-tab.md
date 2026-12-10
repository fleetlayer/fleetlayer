- **Resuming a session that ended long ago no longer needs read of it.** A resume under the session's own tab needs only
  `start` (and `message` for a first prompt), but the control plane forgets a session's tab once its node stops listing
  it, so resuming an older session by its ID needed `read` and `close` of it too, which a role allowed only to start
  that session hadn't. The control plane now asks the session's node for the tab it last had (`link/session_tab`, a new
  link capability `session-tab`) and decides the resume under that name; the session's ID and tab are both checked, so
  a deny on either still holds. An older node is decided as before.
