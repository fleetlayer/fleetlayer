-- Who started each session (its parent), recorded on every start, resume and handoff made by a session, a plugin or a
-- shell, and whether the parent has been told the child is done. The newest start in a tab replaces the one before.
CREATE TABLE session_parents (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    tenant TEXT NOT NULL,
    child_node TEXT NOT NULL,
    child_tab TEXT NOT NULL,
    -- Filled in when the start answers with it, or when the child is first seen.
    child_session_id TEXT,
    -- `<tab>@<node>`, `plugin:<name>@<node>` or `-@<node>` (a shell: recorded as the starter, never told).
    parent TEXT NOT NULL,
    kind TEXT NOT NULL,
    via TEXT NOT NULL,
    notify TEXT NOT NULL,
    started_at INTEGER NOT NULL,
    -- The child has been seen working since it started, so its next idle is the end of its work, not its first prompt.
    worked INTEGER NOT NULL DEFAULT 0,
    notified_at INTEGER,
    -- The last `notify: blocked` notice, so a child blocking over and over tells its parent at most every few minutes.
    blocked_at INTEGER,
    -- What became of the notice: `delivered`, `kept: <why>` (the parent can catch up), `dropped: <why>`.
    notice TEXT
);
CREATE UNIQUE INDEX session_parents_child ON session_parents (tenant, child_node, child_tab);
CREATE INDEX session_parents_session ON session_parents (tenant, child_node, child_session_id);
CREATE INDEX session_parents_at ON session_parents (started_at);
