- **The cell manager fails cells over from a lost node by itself.** It used to wait for `fleetlayer-cells failover`.
  Now a node that has been NotReady or gone for `failover.after_secs` (120) has its cells restored from their replicas
  on the nodes left. When more nodes than `failover.max_lost_nodes` (1) are lost at once, it moves nothing, since that
  may be a partition. It fails over at most `failover.max_cells_per_hour` (50) cells. Lost nodes and held guards fail
  the new `heartbeat.nodes_url` heartbeat, and a stopped watcher fails the manager's `/healthz` ([Many control planes
  on one cluster](cells.md#failover-from-a-lost-node)).
