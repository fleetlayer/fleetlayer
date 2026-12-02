-- One-time join tokens (sc-8724): a fresh box trades one for its own node token at its first contact, so nothing
-- long-lived is placed on it or in its cloud-init. Only hashes are kept.
CREATE TABLE join_tokens (
    tenant TEXT NOT NULL,
    node TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    created_by TEXT NOT NULL,
    used_at INTEGER,
    used_from TEXT
);
CREATE INDEX join_tokens_node ON join_tokens (tenant, node);

-- Which enrolment of the node this is, for the sign-in service's pin of its workload key: a new one when the node is
-- added or joins (a new machine), the same across a token rotation. NULL means the digest of token_hash it was
-- derived from until now (db::enrolment), so the pins already confirmed keep holding; a rotation writes that digest here
-- before it changes the token.
ALTER TABLE nodes ADD COLUMN enrolment TEXT;

-- A token rotation sent to a linked node and not confirmed yet: its new token's hash. The node may link with either
-- until it does, and the one it uses wins.
ALTER TABLE nodes ADD COLUMN pending_token_hash TEXT;

CREATE TABLE token_rotations (
    tenant TEXT NOT NULL,
    node TEXT NOT NULL,
    requested_at INTEGER NOT NULL,
    requested_by TEXT NOT NULL,
    -- pending (not sent yet), sent (the node has the new token, unconfirmed), done, timed_out, failed
    state TEXT NOT NULL,
    finished_at INTEGER,
    problem TEXT,
    PRIMARY KEY (tenant, node, requested_at)
);
