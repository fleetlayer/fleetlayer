-- API tokens may have the 'key-log' scope (sc-12369): an unattended key log monitor's token, which reads the key log's
-- subjects (GET /v1/key-log/subjects) and nothing else. SQLite can't change a CHECK constraint, so the table is
-- rebuilt, with every column it has now (as 0108 left it).
CREATE TABLE api_tokens_new (
    tenant TEXT NOT NULL DEFAULT 'default',
    name TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    scope TEXT NOT NULL CHECK (scope IN ('read', 'admin', 'send', 'approve', 'delegate', 'speak', 'view', 'key-log')),
    created_at INTEGER NOT NULL,
    owner TEXT,
    channels TEXT,
    PRIMARY KEY (tenant, name)
);
INSERT INTO api_tokens_new (tenant, name, token_hash, scope, created_at, owner, channels)
    SELECT tenant, name, token_hash, scope, created_at, owner, channels FROM api_tokens;
DROP TABLE api_tokens;
ALTER TABLE api_tokens_new RENAME TO api_tokens;
