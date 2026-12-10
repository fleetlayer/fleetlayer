## Keeping the control plane's audit log from growing forever

- **What it is:** every entry in the audit log is kept unless the settings say otherwise, so a busy fleet's database
  only grows. The setting that limits it isn't mentioned in the backup or container guides.
- **How it was solved:** `audit_retention_days` (30 at least) prunes entries a published checkpoint or a witness
  already covers, once a day, keeping every hash so `fleetlayer admin audit verify` still checks the log;
  `audit_archive_dir` writes the pruned entries there first, compressed. `/healthz` reports the database's size
  (`database: {bytes, walBytes}`) for an alert on growth.
- **Where it lives now:** docs/access-control.md ("The audit log"). It belongs in docs/guides/backups.md and
  docs/guides/control-plane-container.md: what to keep, where the archive goes, and the alert.
