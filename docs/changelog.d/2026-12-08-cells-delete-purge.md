- **Deleting a cell through the provisioner.** `DELETE /v1/cells/<name>` with `{"reason"}` stops the cell at once and
  sets `purge_at`, 30 days after its earliest standing suspension and at least a day away. `POST
  /v1/cells/<name>/undelete` brings it back until the purge begins. The provisioner still can't delete anything.
- **The purger** (`fleetlayer-cells purge`, installed with a `purger:` section) deletes a deleted cell's namespace,
  replica and Cell when it's due. It runs under its own ServiceAccount and admission policy: it deletes only namespaces
  the manager has labelled for a deletion, waits a day after it first sees each deletion, stops past `max_per_day`
  deletions in a day (holding every cell of the burst) until a person confirms, tells `notify_url` of each step and
  pushes `heartbeat.purger_url`.
