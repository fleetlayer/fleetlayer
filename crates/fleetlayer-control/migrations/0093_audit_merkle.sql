-- The audit log becomes a Merkle tree (RFC 6962 hashing): each row's leaf is its fields encoded by fleetlayer-tlog
-- (AuditEntry), with the signed statement of whoever acted, when someone other than the control plane did (actor_alg,
-- actor_kid, actor_signed). `sig` is the log key's signature on the checkpoint of the tree as that row left it (size =
-- seq), so changing any row breaks the signature of every row after it. Rows written before keep their HMAC chain
-- (legacy_prev_hash, legacy_hash), still checked by `audit verify`; the control plane builds the tree's hashes for them
-- when it starts, and signs the tree with a row of its own.
CREATE TABLE audit_log_merkle (
    tenant TEXT NOT NULL DEFAULT 'default',
    seq INTEGER PRIMARY KEY CHECK (seq >= 1),
    at INTEGER NOT NULL,
    decision TEXT NOT NULL,
    subject TEXT NOT NULL,
    verb TEXT NOT NULL,
    target TEXT NOT NULL,
    reason TEXT NOT NULL,
    count INTEGER NOT NULL DEFAULT 1,
    actor_alg TEXT,
    actor_kid TEXT,
    actor_signed BLOB,
    sig BLOB,
    legacy_prev_hash TEXT,
    legacy_hash TEXT
);
INSERT INTO audit_log_merkle (tenant, seq, at, decision, subject, verb, target, reason, count, legacy_prev_hash, legacy_hash)
    SELECT tenant, seq, at, decision, subject, verb, target, reason, count, prev_hash, hash FROM audit_log ORDER BY seq;
DROP TABLE audit_log;
ALTER TABLE audit_log_merkle RENAME TO audit_log;
CREATE TRIGGER audit_log_no_update BEFORE UPDATE ON audit_log BEGIN SELECT RAISE(ABORT, 'audit_log is append-only'); END;
CREATE TRIGGER audit_log_no_delete BEFORE DELETE ON audit_log BEGIN SELECT RAISE(ABORT, 'audit_log is append-only'); END;

-- The tree's hashes, in the order they become known (fleetlayer_tlog::tree::stored_index): every leaf, then each
-- complete subtree it finishes.
CREATE TABLE audit_hashes (
    idx INTEGER PRIMARY KEY,
    hash BLOB NOT NULL
);
CREATE TRIGGER audit_hashes_no_update BEFORE UPDATE ON audit_hashes BEGIN SELECT RAISE(ABORT, 'audit_hashes is append-only'); END;
CREATE TRIGGER audit_hashes_no_delete BEFORE DELETE ON audit_hashes BEGIN SELECT RAISE(ABORT, 'audit_hashes is append-only'); END;
