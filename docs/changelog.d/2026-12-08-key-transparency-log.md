- **A key transparency log.** Every version of the plane root is now logged in a second Merkle log beside the audit
  log, in the transaction that takes it, with its own key (`key_log_key_file`), published checkpoints
  (`key_log_anchor_dir`) and witnesses (`key_log_witnesses`). Signed policy versions and device chain links follow,
  and clients will check records against its witnessed checkpoints.
