-- Sessions the usage check asked to switch to another harness instead of pausing (`usage.pause.switch`): paused as
-- usual if they haven't switched within ten minutes.
CREATE TABLE usage_switch_asks (
    tenant TEXT NOT NULL DEFAULT 'default',
    node TEXT NOT NULL,
    session_id TEXT NOT NULL,
    harness TEXT NOT NULL,
    asked_at INTEGER NOT NULL,
    PRIMARY KEY (tenant, node, session_id)
);
