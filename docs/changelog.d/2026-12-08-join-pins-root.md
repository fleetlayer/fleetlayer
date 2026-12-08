- **`fleetlayer up --join` pins the plane's root (sc-11112).** It pins only on what you bring: a hosted plane's ID
  (new `--plane fk_…`, after which its kit proof vouches for the root), its root ID (new `--root fr_…`), or either
  typed at the prompt. An address that serves another plane than `--plane` names stops `up` before node.yaml is
  written, as does a root that fails a check. A plane with no root yet, or one that doesn't answer, joins unpinned, and
  `up` says how to pin it later ([When a node joins](plane-root.md#when-a-node-joins)).
