- **A deploy no longer withdraws the questions people have waiting** (questions plugin). When the node restarted, the
  plugin put each session's open questions back before the node had listed its sessions, was told the session didn't
  exist, and withdrew them. Now a session must stay unknown for 30 minutes (asked again every minute) before its
  questions end.
