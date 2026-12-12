- **A subscription made under a session's ID address belongs to that session.** A session that subscribed before the
  control plane knew it got a subscription it couldn't remove once it had a tab name: `fleetlayer unsubscribe` answered
  "There was no such subscription." Now unsubscribing by its name removes it, and its events reach it under that name.
