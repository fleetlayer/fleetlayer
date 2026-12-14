-- Answers to an outside agent (sc-12802). `outside_sent` keeps each message an outside agent sent through the door:
-- the ID it was given (ours, `m_...`), the agent's own ID for it when it gave one (a retry with that ID is never
-- delivered twice), a hash of its text, where it went, and how many answers it has had. `outside_inbox` keeps the
-- answers. Both are keyed by the agent's ID, never its address, go with the agent, and are kept 14 days.
CREATE TABLE outside_sent (
    id TEXT PRIMARY KEY,
    agent_id TEXT NOT NULL REFERENCES outside_agents (id) ON DELETE CASCADE,
    client_id TEXT,
    text_sha256 TEXT NOT NULL,
    to_address TEXT NOT NULL,
    to_session TEXT,
    state TEXT NOT NULL CHECK (state IN ('sending', 'sent', 'failed')),
    replies INTEGER NOT NULL DEFAULT 0,
    at INTEGER NOT NULL
);
CREATE UNIQUE INDEX outside_sent_client ON outside_sent (agent_id, client_id);
CREATE INDEX outside_sent_at ON outside_sent (at);

CREATE TABLE outside_inbox (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    agent_id TEXT NOT NULL REFERENCES outside_agents (id) ON DELETE CASCADE,
    from_address TEXT NOT NULL,
    from_title TEXT NOT NULL,
    in_reply_to TEXT,
    text TEXT NOT NULL,
    at INTEGER NOT NULL
);
CREATE INDEX outside_inbox_agent ON outside_inbox (agent_id, id);
CREATE INDEX outside_inbox_at ON outside_inbox (at);
