-- The key transparency log, version 2 (sc-11064, crate::key_log): each leaf names its record only by a tag salted
-- with the plane root's ID (fleetlayer_tlog::key_leaf), so anyone may read every leaf without learning whose records
-- they are. A new log, with tables and an origin of its own: the rows of key_log (version 1) are logged into it again
-- once at start (key_log_rebuilt marks that done), and version 1's tables are kept, unused, as they were.
CREATE TABLE key_leaves (
    seq INTEGER PRIMARY KEY CHECK (seq >= 1),
    root TEXT NOT NULL,
    kind TEXT NOT NULL,
    subject TEXT NOT NULL,
    record_seq INTEGER NOT NULL CHECK (record_seq >= 1),
    hash TEXT NOT NULL,
    at INTEGER NOT NULL,
    sig BLOB NOT NULL,
    UNIQUE (kind, subject, record_seq)
);
CREATE TRIGGER key_leaves_no_update BEFORE UPDATE ON key_leaves BEGIN SELECT RAISE(ABORT, 'key_leaves is append-only'); END;
CREATE TRIGGER key_leaves_no_delete BEFORE DELETE ON key_leaves BEGIN SELECT RAISE(ABORT, 'key_leaves is append-only'); END;

CREATE TABLE key_leaf_hashes (
    idx INTEGER PRIMARY KEY,
    hash BLOB NOT NULL
);
CREATE TRIGGER key_leaf_hashes_no_update BEFORE UPDATE ON key_leaf_hashes
BEGIN
    SELECT RAISE(ABORT, 'key_leaf_hashes is append-only');
END;
CREATE TRIGGER key_leaf_hashes_no_delete BEFORE DELETE ON key_leaf_hashes
BEGIN
    SELECT RAISE(ABORT, 'key_leaf_hashes is append-only');
END;

CREATE TABLE key_leaf_cosignatures (
    size INTEGER NOT NULL,
    cosigner TEXT NOT NULL,
    key_id INTEGER NOT NULL,
    sig BLOB NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (size, cosigner, key_id)
);
CREATE INDEX key_leaf_cosignatures_by_witness ON key_leaf_cosignatures (cosigner, key_id, size);
CREATE TRIGGER key_leaf_cosignatures_no_update BEFORE UPDATE ON key_leaf_cosignatures
BEGIN
    SELECT RAISE(ABORT, 'key log cosignatures are append-only');
END;
CREATE TRIGGER key_leaf_cosignatures_no_delete BEFORE DELETE ON key_leaf_cosignatures
BEGIN
    SELECT RAISE(ABORT, 'key log cosignatures are append-only');
END;

-- One row once version 1's rows are logged again (crate::key_log::rebuild): it never runs twice, and the log takes
-- no new record until it's there. A plane whose version 1 has no rows has nothing to log again.
CREATE TABLE key_log_rebuilt (
    one INTEGER PRIMARY KEY CHECK (one = 1),
    rows INTEGER NOT NULL,
    at INTEGER NOT NULL
);
INSERT INTO key_log_rebuilt (one, rows, at) SELECT 1, 0, 0 WHERE NOT EXISTS (SELECT 1 FROM key_log);
