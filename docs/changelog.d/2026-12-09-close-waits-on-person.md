- **Closing a session no longer hides what waits on you** (sc-11052). `fleetlayer session close` refuses while the
  session's last message asks you something, asks you to look or decide, or hands you a page or a link, and you haven't
  answered since, quoting it. The session asks it with `fleetlayer ask` first (its questions stay after it closes), or
  `--force` closes it anyway. Every way of closing through Fleetlayer checks it; the node's own closes (restarts,
  account switches, a role window's end) don't.
