- **`fleetlayer ask pending` says which nodes are offline** (sc-11938). An empty list from a node with no questions
  looked the same as a node that wasn't there. Now `--json` adds `nodes: [{node, online, questions}]`, and the plain
  list names the nodes that are offline now.
