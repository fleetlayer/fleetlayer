- **Resuming a session makes nobody its parent, and needs no read of it** (sc-11233). A resume used to make whoever
  resumed it the session's parent, with close and read of its whole history, so it was also checked as `close` and
  `read` of the session. Now a resume under the session's own tab (or no `--tab`) is checked as `start` alone, with its first prompt, if any, checked as a message into
  that session; one under another tab still needs `close` and `read` of it. The parent the session had before stands again if it's still running (and is told once more when
  it's done); otherwise the session has none. A session's own node reporting a resume is treated the same way.
