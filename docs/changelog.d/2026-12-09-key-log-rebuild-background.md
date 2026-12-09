- **A control plane answers while it logs its old key log again.** On the first start after the key log's second
  version, re-logging the old log's rows ran before the control plane listened, with a full read of the audit log
  for each row, so a control plane with a large audit log was unreachable for a while. It now runs in the background
  (the key log takes no new record until it's done), and an index makes each lookup quick.
