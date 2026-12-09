-- Admins' bindings of the key transparency log's key to the plane root (sc-9497, crate::key_proof): the newest from
-- each admin. Nodes take the log's key only with one signed by an admin of the root they pin, now.
CREATE TABLE key_log_bindings (
    signer TEXT PRIMARY KEY,
    log_key TEXT NOT NULL,
    body TEXT NOT NULL,
    at INTEGER NOT NULL
);
