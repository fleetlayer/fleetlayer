- **A session moved off a full Claude account is no longer left closed when its resume fails** (sc-12836). A node
  closed a session to move it just after the node restarted. herdr gave up on the resume after 30 seconds, while
  Claude Code was still drawing its first screen. Nothing retried it and nothing told anyone. Now a herdr start waits
  longer while the agent still runs in its tab or the tab shows only an empty frame. It gives up after about two
  minutes in all. A start whose agent exited still fails at once. A move whose resume fails tries once more. If that
  fails too, the node publishes `accounts.resume_failed` on the `accounts` channel as trouble. The event gives the
  command that resumes the session.
- **A usage-limit menu that was up before the node restarted waits for its session's account** (sc-12836). After a
  restart the account plugin doesn't know which account a session is on until the session registers again. Until
  then a stale menu looked fresh, so the session was closed and moved for nothing. The node now waits up to three
  minutes for the account before it moves the session.
