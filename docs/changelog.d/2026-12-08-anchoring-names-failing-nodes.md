- **A node that the sign-in service keeps refusing is named on its own in the health check.** One node's lookup
  failing on every pass made each node's heartbeat read "hasn't checked the fleet's nodes for N minutes", though every
  other node was being checked. Now the heartbeat names the nodes that have failed for two hours, and when the cause is
  the checking node's own key not being confirmed, it says to run `fleetlayer identity enrol`.
