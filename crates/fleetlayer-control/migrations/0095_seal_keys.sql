-- Sealing keys bound to the plane root's admin devices (sc-9494, docs/envelopes.md): each binding is signed by the
-- device's own admin key, one per device, replaced only by a newer one. The control plane checks and serves them; it
-- can't make one. A sealing key is bound to one device only.
CREATE TABLE seal_keys (
    tenant TEXT NOT NULL,
    signer TEXT NOT NULL,
    recipient TEXT NOT NULL,
    body TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (tenant, signer)
);
CREATE UNIQUE INDEX seal_keys_recipient ON seal_keys (tenant, recipient);
