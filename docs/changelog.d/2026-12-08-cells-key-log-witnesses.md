- **Hosted cells' key logs can have witnesses.** The provisioner's `key_log_witnesses` reaches every cell: it writes the
  list into the cell's `plane-settings` Secret when it makes the cell and keeps it in step at each renewal pass, and the
  cell's control plane reads it at start through the new `key_log_witnesses_file` setting (any plane can use it in
  place of `key_log_witnesses`). A running cell takes a changed list at its next restart.
