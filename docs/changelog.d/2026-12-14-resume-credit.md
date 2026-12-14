- **A resumed session no longer reads as resumed by the session that started it.** When a session is resumed (by the
  account rotation moving it to another account, say), the session that first started it becomes its parent again if
  it's still running. The fleet list and the dashboard then said "resumed by" that session, though it had done
  nothing. They now say "started by" it, and a resume is never credited to a session.
