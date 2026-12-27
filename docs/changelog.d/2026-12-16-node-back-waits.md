- **A paused box's kind stays down through a brief reconnect.** `up_when_node_back` marks a kind up only once its
  node has been offline for 10 minutes since the mark. A node that dropped for a moment while its box was being
  paused used to mark the kind up as its server was deleted, so a lease could have started on a machine that was gone.
