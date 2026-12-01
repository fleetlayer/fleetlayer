-- Usage-aware pausing (`docs/usage.md`, "Pausing"): each session's tier (1 pauses first; none: never paused), whether
-- a person carried a paused one on by hand (`unpaused`, until usage next crosses its threshold), and the sessions
-- paused now with when their turn is interrupted.
CREATE TABLE session_tiers (
    tenant TEXT NOT NULL DEFAULT 'default',
    node TEXT NOT NULL,
    session_id TEXT NOT NULL,
    tier INTEGER NOT NULL,
    unpaused INTEGER NOT NULL DEFAULT 0,
    set_by TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (tenant, node, session_id)
);

CREATE TABLE usage_pauses (
    tenant TEXT NOT NULL DEFAULT 'default',
    node TEXT NOT NULL,
    session_id TEXT NOT NULL,
    harness TEXT NOT NULL,
    tier INTEGER NOT NULL,
    paused_at INTEGER NOT NULL,
    -- When its turn is interrupted if it's still working (NULL: never, or done).
    interrupt_at INTEGER,
    until TEXT,
    why TEXT NOT NULL,
    PRIMARY KEY (tenant, node, session_id)
);

-- When the pause check last ran, for the health check: a check that stopped would leave sessions paused for good.
CREATE TABLE usage_checks (
    tenant TEXT PRIMARY KEY,
    at INTEGER NOT NULL
);
