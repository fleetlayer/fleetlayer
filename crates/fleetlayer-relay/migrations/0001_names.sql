-- Each name a control plane claimed, bound to the Ed25519 key that claimed it.
CREATE TABLE names (
    name TEXT PRIMARY KEY,
    key BLOB NOT NULL UNIQUE,
    created_at INTEGER NOT NULL,
    -- SHA-256 of the claiming address with the relay's salt, for the daily limit: never the address itself.
    created_by TEXT NOT NULL,
    last_seen INTEGER NOT NULL,
    -- Why it's blocked (fleetlayer-relay block), or NULL.
    blocked TEXT,
    -- This calendar month's bytes through the relay, both ways, for the monthly cap.
    month TEXT NOT NULL DEFAULT '',
    month_bytes INTEGER NOT NULL DEFAULT 0
) STRICT;

CREATE INDEX names_by_creator ON names (created_by, created_at);
