-- A person's own devices (a phone app): each holds a token that acts as that person and nobody else, added after
-- they sign in and removed one by one. Only the token's hash is kept.
CREATE TABLE devices (
    id TEXT PRIMARY KEY,
    tenant TEXT NOT NULL,
    -- The person's ID (`p_…`).
    person TEXT NOT NULL,
    label TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL,
    last_used_at INTEGER,
    -- Who added it: `signin:<name>` or the command line's actor.
    added_by TEXT NOT NULL
);
CREATE INDEX devices_person ON devices (tenant, person);

-- What one person has marked on one session: read or unread, as of which status change of the session (its own
-- `statusChangedAt`, so only the node's clock is compared with itself), and muted (a background session that never
-- shows as unread to them). A read or unread mark made before the session's status changed again no longer holds.
CREATE TABLE session_marks (
    tenant TEXT NOT NULL,
    person TEXT NOT NULL,
    node TEXT NOT NULL,
    session_id TEXT NOT NULL,
    -- The session's `statusChangedAt` (milliseconds) when they marked it read or unread; -1: never marked.
    marked_changed INTEGER NOT NULL DEFAULT -1,
    unread INTEGER NOT NULL DEFAULT 0,
    muted INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (tenant, person, node, session_id)
);
