-- A session missing from its node's list counts as gone only once that's confirmed (still missing after a short
-- wait while its node is linked). Each one waiting is kept here, so a control plane that restarts meanwhile still
-- checks it, and its parent still hears.
CREATE TABLE pending_gone (
    tenant TEXT NOT NULL,
    node TEXT NOT NULL,
    session_id TEXT NOT NULL,
    previous TEXT,
    -- The session as its node last pushed it (JSON).
    session TEXT NOT NULL,
    renamed_to TEXT,
    at INTEGER NOT NULL,
    PRIMARY KEY (tenant, node, session_id)
);
