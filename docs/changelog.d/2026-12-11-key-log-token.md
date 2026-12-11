- **A key-log token for an unattended key log monitor.** `fleetlayer admin token add <name> --scope key-log` makes a
  token that reads the key log's subjects (`GET /v1/key-log/subjects`) and nothing else: every other route refuses it.
  `fleetlayer plane root key-log check --token-file <file>` reads with it on any machine that pinned the fleet key
  (`plane root show --root`), with no admin key and no admin token. `--admin-token-file` is now another name for
  `--token-file`.
