- **An approval window that fails to open on the Mac is tried again.** Just after an install or a restart, macOS can
  refuse to start the Fleetlayer Approve app (`GetProcessPID() returned -600`). approve-mac then forgot the request,
  so it never appeared on the Mac. Now it tries again after 3 seconds, then 10 and 30 seconds, 2 minutes and every 5
  minutes. After three failed tries, `fleetlayer status` reports the request. A node restart shows every request still
  waiting, including those that arrived while the node was down.
