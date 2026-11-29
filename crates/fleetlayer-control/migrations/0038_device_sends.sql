-- What a person's device has sent, by the ID the device gave each message, so a retry on a bad connection never says
-- the same thing twice. `state`: `sending` (asked of the node, no answer yet), `sent` (with the node's answer in
-- `result`), `unknown` (the node may or may not have typed it: never sent again under this ID).
CREATE TABLE device_sends (
    tenant TEXT NOT NULL,
    person TEXT NOT NULL,
    message_id TEXT NOT NULL,
    target TEXT NOT NULL,
    state TEXT NOT NULL,
    result TEXT,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (tenant, person, message_id)
);
CREATE INDEX device_sends_created ON device_sends (created_at);
