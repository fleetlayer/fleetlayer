- **A token the control plane refuses fails the pages and dashboard health checks at once (sc-11879).** A failed fleet
  read waits 90 seconds before it counts as a problem, so a restart doesn't alert. A 401 or 403 means the plane is up
  and turned the token down, which waiting won't fix, so it no longer waits.
