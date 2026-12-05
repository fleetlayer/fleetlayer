-- One row per phone that registered for pushes. The handle and the phone's management key are kept only as SHA-256
-- hashes, so reading this database doesn't let anyone push or change a registration. The push token is kept in clear:
-- Apple and Google need it to deliver.
CREATE TABLE devices (
    handle_hash TEXT PRIMARY KEY,
    key_hash TEXT NOT NULL,
    app TEXT NOT NULL,
    platform TEXT NOT NULL,
    token TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    used_at INTEGER NOT NULL
);
