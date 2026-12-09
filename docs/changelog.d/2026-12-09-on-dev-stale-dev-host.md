- **`scripts/on-dev` builds on a pool member its checkout's copy of the host list predates.** A `.dev-host` copied
  into a checkout before a machine joined the pool had no line for it, so on-dev handed that machine's free slot back
  and queued on the full ones instead. It now takes the shared `~/.config/fleetlayer/dev-hosts` line for it, and says
  so.
