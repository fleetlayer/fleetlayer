-- The sessions a person chose to carry on on the overflow account once every other account is spent (sc-12809,
-- `docs/usage.md`, "An overflow account"): none by default. `set_by` is who turned it on.
CREATE TABLE session_overflow (
    tenant TEXT NOT NULL DEFAULT 'default',
    node TEXT NOT NULL,
    session_id TEXT NOT NULL,
    set_by TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (tenant, node, session_id)
);
