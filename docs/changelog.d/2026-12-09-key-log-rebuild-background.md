- **A control plane answers while it logs its old key log again.** On the first start after the key log's second
  version, re-logging the old log's rows ran before the control plane listened, with a full read of the audit log
  for each row, so a control plane with a large audit log was unreachable for a while. It now runs in the background
  (the key log takes no new record until it's done), and an index makes each lookup quick.
- **No admin can vouch for the key log key of a control plane with no `key_log_key_file`.** That key is derived from
  a public value, so `fleetlayer plane root key-log` refuses it and nodes ignore a binding for it. Give the control
  plane a key file first.
- **A control plane with no `key_log_key_file` says so on its health,** as a warning: no admin can vouch for its key
  log key, so nodes don't check signed records against the log until it has one.
