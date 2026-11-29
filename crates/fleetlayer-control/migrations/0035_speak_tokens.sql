-- API tokens may have the 'speak' scope: a service that only says something in a session and resumes one as the
-- signed-in person it names (`Fleetlayer-Person`), and reads the fleet's sessions (a page's chat). SQLite can't change a
-- CHECK constraint, so the table is rebuilt.
CREATE TABLE api_tokens_new (
    tenant TEXT NOT NULL DEFAULT 'default',
    name TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    scope TEXT NOT NULL CHECK (scope IN ('read', 'admin', 'send', 'approve', 'delegate', 'speak')),
    created_at INTEGER NOT NULL,
    owner TEXT,
    PRIMARY KEY (tenant, name)
);
INSERT INTO api_tokens_new (tenant, name, token_hash, scope, created_at, owner)
    SELECT tenant, name, token_hash, scope, created_at, owner FROM api_tokens;
DROP TABLE api_tokens;
ALTER TABLE api_tokens_new RENAME TO api_tokens;
