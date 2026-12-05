-- Browser keys (sc-9994): a browser's own P-256 key, enrolled by a plane-root admin's signed statement, with which a
-- view-only dashboard signs in the person it's for. A revoked key stays as a row, so the same key is never enrolled
-- again (a replayed statement does nothing).
CREATE TABLE browser_keys (
    tenant TEXT NOT NULL DEFAULT 'default',
    kid TEXT NOT NULL PRIMARY KEY,
    public_key BLOB NOT NULL UNIQUE,
    person TEXT NOT NULL,
    handle TEXT NOT NULL,
    label TEXT NOT NULL,
    origin TEXT NOT NULL,
    scope TEXT NOT NULL CHECK (scope IN ('view')),
    status TEXT NOT NULL CHECK (status IN ('active', 'revoked')),
    enrolled_by TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    last_used_at INTEGER,
    revoked_at INTEGER,
    revoked_by TEXT
);
CREATE INDEX browser_keys_person ON browser_keys (tenant, person, status);
