- **`fleetlayer status` shows a plugin switched off in node.yaml as `off`.** It used to read `broken (switched off in
  node.yaml)`, which looks like a fault. The node's health is unchanged: a switched-off plugin never made it
  unhealthy. `node/status` now carries each plugin's `enabled` (sc-13383).
