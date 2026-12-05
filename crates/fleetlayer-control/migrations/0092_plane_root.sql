-- The plane's root document (sc-9491, docs/plane-root.md): each signed version, made on an admin's device, and the
-- one setup code that lets the first version in. The control plane checks a version extends the chain before storing
-- it; it can't sign one itself.
CREATE TABLE plane_root (
    tenant TEXT NOT NULL,
    version INTEGER NOT NULL,
    body TEXT NOT NULL,
    accepted_at INTEGER NOT NULL,
    PRIMARY KEY (tenant, version)
);
CREATE TABLE plane_root_setup (
    tenant TEXT NOT NULL PRIMARY KEY,
    code_hash TEXT NOT NULL,
    expires_at INTEGER NOT NULL
);
