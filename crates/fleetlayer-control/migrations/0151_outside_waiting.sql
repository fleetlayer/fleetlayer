-- A message from an outside agent to a session that isn't running waits for it (sc-12802): its text is kept here until
-- it's delivered, refused or a day has passed, and `outside_sent` gains the states for that. The text is deleted with
-- the row, with secure_delete on (`crate::outside_inbox`).
CREATE TABLE outside_sent_new (
    id TEXT PRIMARY KEY,
    agent_id TEXT NOT NULL REFERENCES outside_agents (id) ON DELETE CASCADE,
    client_id TEXT,
    text_sha256 TEXT NOT NULL,
    to_address TEXT NOT NULL,
    to_session TEXT,
    state TEXT NOT NULL CHECK (state IN ('sending', 'sent', 'failed', 'waiting', 'expired')),
    replies INTEGER NOT NULL DEFAULT 0,
    at INTEGER NOT NULL
);
INSERT INTO outside_sent_new SELECT id, agent_id, client_id, text_sha256, to_address, to_session, state, replies, at
    FROM outside_sent;
DROP TABLE outside_sent;
ALTER TABLE outside_sent_new RENAME TO outside_sent;
CREATE UNIQUE INDEX outside_sent_client ON outside_sent (agent_id, client_id);
CREATE INDEX outside_sent_at ON outside_sent (at);

CREATE TABLE outside_waiting (
    id TEXT PRIMARY KEY REFERENCES outside_sent (id) ON DELETE CASCADE,
    agent_id TEXT NOT NULL REFERENCES outside_agents (id) ON DELETE CASCADE,
    to_address TEXT NOT NULL,
    text TEXT NOT NULL,
    until INTEGER NOT NULL,
    woken INTEGER NOT NULL DEFAULT 0,
    at INTEGER NOT NULL
);
CREATE INDEX outside_waiting_agent ON outside_waiting (agent_id);
CREATE INDEX outside_waiting_to ON outside_waiting (to_address);
