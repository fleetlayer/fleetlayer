-- Witness cosignatures of the audit log's checkpoints (sc-9598, docs/access-control.md "Witnesses"): each witness
-- named in audit_witnesses cosigns a checkpoint only once it has checked the tree is consistent with the last one it
-- cosigned for this log, so the log can't show one tree to some and a different tree to others. Kept forever,
-- append-only, like the log itself.
CREATE TABLE audit_cosignatures (
    size INTEGER NOT NULL,
    cosigner TEXT NOT NULL,
    key_id INTEGER NOT NULL,
    sig BLOB NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (size, cosigner, key_id)
);
-- How far each witness got (its largest size), without scanning every tree.
CREATE INDEX audit_cosignatures_by_witness ON audit_cosignatures (cosigner, key_id, size);

CREATE TRIGGER audit_cosignatures_no_update BEFORE UPDATE ON audit_cosignatures
BEGIN
    SELECT RAISE(ABORT, 'audit cosignatures are append-only');
END;
CREATE TRIGGER audit_cosignatures_no_delete BEFORE DELETE ON audit_cosignatures
BEGIN
    SELECT RAISE(ABORT, 'audit cosignatures are append-only');
END;
