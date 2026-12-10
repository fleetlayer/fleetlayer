-- sc-11949: what the key log logs late or again says so in the log, with a marker leaf just before each such leaf,
-- so the owner's monitor needn't take the control plane's word for it (crate::key_log).
--
-- One row:
-- * transition: 'pending' for a log that has leaves from before markers, which gets one block naming its late leaves
--   at its next start; 'written' once it has; 'none' for a log that never needs one. It's never written twice.
-- * backfill_closed_at: set once backfill can't happen any more (heads taken before the log are all logged, or the
--   log already has more than version 1's leaves). After it, a head with no leaf is refused, never backfilled.
CREATE TABLE key_log_markers (
    one INTEGER PRIMARY KEY CHECK (one = 1),
    transition TEXT NOT NULL CHECK (transition IN ('pending', 'none', 'written')),
    backfill_closed_at INTEGER
);
INSERT INTO key_log_markers (one, transition, backfill_closed_at) SELECT
    1,
    CASE WHEN EXISTS (SELECT 1 FROM key_leaves) THEN 'pending' ELSE 'none' END,
    CASE
        -- Nothing was ever taken: a new plane, which logs every record as it's taken.
        WHEN NOT EXISTS (SELECT 1 FROM key_log) AND NOT EXISTS (SELECT 1 FROM key_leaves)
            AND NOT EXISTS (SELECT 1 FROM plane_root) AND NOT EXISTS (SELECT 1 FROM signed_policies) THEN 0
        -- More leaves than version 1 had: backfill ran, or records were logged as taken.
        WHEN (SELECT COUNT(*) FROM key_leaves) > (SELECT COUNT(*) FROM key_log) THEN 0
        ELSE NULL
    END;
CREATE TRIGGER key_log_markers_no_delete BEFORE DELETE ON key_log_markers
BEGIN
    SELECT RAISE(ABORT, 'key_log_markers is kept');
END;
-- A transition is written once, and backfill, once closed, stays closed.
CREATE TRIGGER key_log_markers_once BEFORE UPDATE ON key_log_markers
WHEN OLD.transition != 'pending' AND NEW.transition != OLD.transition
    OR OLD.backfill_closed_at IS NOT NULL AND (NEW.backfill_closed_at IS NULL OR NEW.backfill_closed_at != OLD.backfill_closed_at)
BEGIN
    SELECT RAISE(ABORT, 'a key log transition is written once, and backfill stays closed');
END;
