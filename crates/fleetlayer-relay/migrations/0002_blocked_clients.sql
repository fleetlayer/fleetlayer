-- Clients blocked for abuse, by address or prefix (`198.51.100.7`, `2001:db8::/48`): their connections are closed
-- and they can't claim names.
CREATE TABLE blocked_clients (
    prefix TEXT PRIMARY KEY,
    why TEXT NOT NULL,
    at INTEGER NOT NULL
);
