-- The key transparency log (sc-9497, crate::key_log): one row per record that says who may speak for whom (a device
-- chain link, a signed policy version, a plane root version), as a fleetlayer_tlog::KeyLeaf, in a Merkle tree of its
-- own with its own key and witnesses. Each row keeps the log key's signature on the checkpoint of the tree as that row
-- left it, like audit_log. Append-only.
CREATE TABLE key_log (
    seq INTEGER PRIMARY KEY CHECK (seq >= 1),
    kind TEXT NOT NULL,
    subject TEXT NOT NULL,
    record_seq INTEGER NOT NULL CHECK (record_seq >= 1),
    hash TEXT NOT NULL,
    at INTEGER NOT NULL,
    sig BLOB NOT NULL,
    UNIQUE (kind, subject, record_seq)
);
CREATE TRIGGER key_log_no_update BEFORE UPDATE ON key_log BEGIN SELECT RAISE(ABORT, 'key_log is append-only'); END;
CREATE TRIGGER key_log_no_delete BEFORE DELETE ON key_log BEGIN SELECT RAISE(ABORT, 'key_log is append-only'); END;

-- The tree's hashes, in the order they become known (fleetlayer_tlog::tree::stored_index).
CREATE TABLE key_hashes (
    idx INTEGER PRIMARY KEY,
    hash BLOB NOT NULL
);
CREATE TRIGGER key_hashes_no_update BEFORE UPDATE ON key_hashes BEGIN SELECT RAISE(ABORT, 'key_hashes is append-only'); END;
CREATE TRIGGER key_hashes_no_delete BEFORE DELETE ON key_hashes BEGIN SELECT RAISE(ABORT, 'key_hashes is append-only'); END;

-- Witnesses' cosignatures on the key log's checkpoints.
CREATE TABLE key_cosignatures (
    size INTEGER NOT NULL,
    cosigner TEXT NOT NULL,
    key_id INTEGER NOT NULL,
    sig BLOB NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (size, cosigner, key_id)
);
CREATE INDEX key_cosignatures_by_witness ON key_cosignatures (cosigner, key_id, size);
CREATE TRIGGER key_cosignatures_no_update BEFORE UPDATE ON key_cosignatures
BEGIN
    SELECT RAISE(ABORT, 'key log cosignatures are append-only');
END;
CREATE TRIGGER key_cosignatures_no_delete BEFORE DELETE ON key_cosignatures
BEGIN
    SELECT RAISE(ABORT, 'key log cosignatures are append-only');
END;
