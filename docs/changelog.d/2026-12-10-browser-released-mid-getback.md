- **A command waiting on a tab the shared browser was getting back is answered when the tab is let go.** If Fleetlayer
  for Chrome released the tab (or the person cancelled the debugging bar) while the bridge was getting it back after
  Chrome took it away for a moment, the commands waiting for it were dropped unanswered, and the agent's call hung
  until it timed out. Now they fail at once with the reason, and the agent hears the tab was let go.
