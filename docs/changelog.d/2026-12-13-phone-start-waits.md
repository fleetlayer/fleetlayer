- **Starting a session from the phone waits as long as the computer does.** Start shows a spinner until the computer
  answers, and the app now waits longer than the control plane before giving up. Before, it gave up a second early on
  a slow start, which had in fact worked. If the answer is lost, the app looks for the new session in your list before
  saying it failed. When Claude Code is waiting for its first-run setup at the computer, New Session says so as a
  warning, since the session did open.
