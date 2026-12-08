- **`fleetlayer up --join` pins the plane's root (sc-11112).** A hosted plane's root is pinned on its kit proof, with
  no question; a plane set up by hand asks you to confirm the root ID its owner gave you, or takes it as the new
  `--root fr_…`. A root that fails a check stops `up` before node.yaml is written; a plane with no root yet, or one
  that doesn't answer, joins unpinned, and `up` says how to pin it later ([When a node
  joins](plane-root.md#when-a-node-joins)).
