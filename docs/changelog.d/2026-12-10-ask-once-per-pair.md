- **A new fleet asks before its first message between two nodes.** On a fleet that keeps Fleetlayer's default
  `ask:` rules, the first time a session on one node messages a session on another, the person is asked ("planning
  on laptop wants to message review on server"), and one Allow lets every session on the first node message every
  session on the second for 30 days, renewed while it's used. Same-node messages, replies and a session's word to the
  session that started it never ask. A fleet with its own `ask:` list is unchanged. `another-machine` names such
  targets in any rule's `to:`, and held approvals show when each was last used (sc-11020).
