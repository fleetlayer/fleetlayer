- **A new machine's AI auth hub shows Codex usage, without a warning every minute.** The node.yaml that
  `fleetlayer up` writes didn't grant the hub `reading.subscribe`. The hub needs it to hear each machine's Codex
  readings, so it logged a warning every minute that a newcomer couldn't act on. `up` now grants it. A hub whose
  node.yaml still leaves it out says once what to add, then stops asking.
