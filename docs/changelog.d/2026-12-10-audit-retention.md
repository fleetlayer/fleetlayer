- **The audit log can keep entries for a set time.** With `audit_retention_days` (30 at least) in the control plane's
  settings, entries older than that are pruned once a day. Only entries a published checkpoint or a witness already
  covers are pruned. Every one of the tree's hashes stays, and `audit verify` still checks the whole log from the
  newest pruned entry on. Each prune writes its own entry, and with `audit_archive_dir` the entries are first written
  there, compressed (sc-12069).
