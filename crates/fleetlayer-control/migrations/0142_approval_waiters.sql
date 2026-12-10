-- An approval `for: once` is bound to the call that waits for it (sc-12208): `waiter` is a hash of the nonce that call
-- made, and only a call carrying the same nonce, with the same subject, verb and target, spends it. `waited_at` is
-- when the waiter last asked or looked; a waiter that has gone quiet, or said it stopped waiting, leaves its request
-- `withdrawn`, which nothing decides or spends again. SQLite can't change a CHECK constraint, so the table is rebuilt,
-- with every column it has now.
CREATE TABLE approvals_new (
    tenant TEXT NOT NULL DEFAULT 'default',
    id TEXT NOT NULL PRIMARY KEY,
    subject TEXT NOT NULL,
    verb TEXT NOT NULL,
    target TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('pending', 'approved', 'denied', 'withdrawn')),
    hold_ms INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    decided_at INTEGER,
    expires_at INTEGER,
    decided_by TEXT,
    ended_by TEXT,
    detail TEXT,
    strong INTEGER NOT NULL DEFAULT 0,
    detail_by TEXT,
    decision_key TEXT,
    decision_sig TEXT,
    owner TEXT,
    agent_detail TEXT,
    goes_to TEXT,
    waiter TEXT,
    waited_at INTEGER
);
INSERT INTO approvals_new (tenant, id, subject, verb, target, status, hold_ms, created_at, decided_at, expires_at,
    decided_by, ended_by, detail, strong, detail_by, decision_key, decision_sig, owner, agent_detail, goes_to)
    SELECT tenant, id, subject, verb, target, status, hold_ms, created_at, decided_at, expires_at, decided_by, ended_by,
        detail, strong, detail_by, decision_key, decision_sig, owner, agent_detail, goes_to FROM approvals;
DROP TABLE approvals;
ALTER TABLE approvals_new RENAME TO approvals;
CREATE INDEX approvals_lookup ON approvals (tenant, subject, verb, target, status);
CREATE INDEX approvals_waiter ON approvals (tenant, waiter) WHERE waiter IS NOT NULL;
