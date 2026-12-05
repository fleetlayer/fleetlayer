-- API tokens may have the 'view' scope (sc-9994): a view-only dashboard reads the fleet as the person it names
-- (`Fleetlayer-Person`) and changes nothing; the control plane refuses it every change. SQLite can't change a CHECK
-- constraint, so the table is rebuilt, with every column it has now (0062 added channels).
CREATE TABLE api_tokens_new (
    tenant TEXT NOT NULL DEFAULT 'default',
    name TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    scope TEXT NOT NULL CHECK (scope IN ('read', 'admin', 'send', 'approve', 'delegate', 'speak', 'view')),
    created_at INTEGER NOT NULL,
    owner TEXT,
    channels TEXT,
    PRIMARY KEY (tenant, name)
);
INSERT INTO api_tokens_new (tenant, name, token_hash, scope, created_at, owner, channels)
    SELECT tenant, name, token_hash, scope, created_at, owner, channels FROM api_tokens;
DROP TABLE api_tokens;
ALTER TABLE api_tokens_new RENAME TO api_tokens;
