-- Audit-log retention (sc-12069, `audit_retention.rs`): rows older than the retention are pruned up to a horizon, the
-- newest pruned position S. Row S itself stays: its leaf and its signature on the tree at size S are where `audit
-- verify` starts. The tree's hashes (audit_hashes) all stay.
--
-- A horizon only moves forward and is never changed or removed.
CREATE TABLE audit_horizon (
    seq INTEGER PRIMARY KEY,        -- S: rows below it are pruned
    root BLOB NOT NULL,             -- the tree's root at size S, as row S signed it
    at INTEGER NOT NULL,            -- row S's own time (ms)
    pruned_at INTEGER NOT NULL      -- when the horizon was set (ms)
);
CREATE TRIGGER audit_horizon_forward BEFORE INSERT ON audit_horizon
WHEN NEW.seq <= COALESCE((SELECT MAX(seq) FROM audit_horizon), 0)
BEGIN
    SELECT RAISE(ABORT, 'audit_horizon only moves forward');
END;
CREATE TRIGGER audit_horizon_no_update BEFORE UPDATE ON audit_horizon
BEGIN
    SELECT RAISE(ABORT, 'audit_horizon is append-only');
END;
CREATE TRIGGER audit_horizon_no_delete BEFORE DELETE ON audit_horizon
BEGIN
    SELECT RAISE(ABORT, 'audit_horizon is append-only');
END;

-- audit_log still refuses every update, and refuses a delete except of a row below the horizon.
DROP TRIGGER audit_log_no_delete;
CREATE TRIGGER audit_log_no_delete BEFORE DELETE ON audit_log
WHEN OLD.seq >= COALESCE((SELECT MAX(seq) FROM audit_horizon), 0)
BEGIN
    SELECT RAISE(ABORT, 'audit_log is append-only');
END;
