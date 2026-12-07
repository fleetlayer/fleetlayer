-- HTTPS served by the control plane itself (`tls:` in control.yaml, docs/tls.md): its ACME account and its
-- certificate chain, so they move with the database. Never the private key, which stays in `tls.dir` on the machine.
CREATE TABLE tls_store (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL,
    at INTEGER NOT NULL
);
