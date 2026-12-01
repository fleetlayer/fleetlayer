-- Messages from senders the policy's message limits cover (`messages_per_hour`, `distinct_recipients_per_hour`):
-- kept an hour, so a limit holds across a restart (sc-8043). Senders no limit covers get no rows.
CREATE TABLE message_sends (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    who TEXT NOT NULL,
    recipient TEXT NOT NULL,
    at INTEGER NOT NULL
);
CREATE INDEX message_sends_who ON message_sends (who, at);
