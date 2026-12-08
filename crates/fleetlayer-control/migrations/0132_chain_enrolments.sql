-- Typed-code enrolment (`docs/device-chains.md`, "Add a device"; `fleetlayer_plane::enrol`): the plane only relays the
-- m.sas.v1 messages between a person's device already on their chain (E, which made the enrolment) and the new device
-- (N, which joined with the code). Kept: the code's hash, who may post, how it ended. The messages are deleted when it
-- ends; the row stays a quarter of an hour, so two mismatches in a row make add-device wait.
CREATE TABLE chain_enrolments (
    id TEXT NOT NULL PRIMARY KEY,
    tenant TEXT NOT NULL,
    person TEXT NOT NULL,
    device TEXT NOT NULL,
    code_hash TEXT NOT NULL UNIQUE,
    new_token_hash TEXT,
    transaction_id TEXT,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    messages INTEGER NOT NULL DEFAULT 0,
    polls INTEGER NOT NULL DEFAULT 0,
    ended_at INTEGER,
    outcome TEXT,
    code TEXT,
    reason TEXT
);
CREATE INDEX chain_enrolments_person ON chain_enrolments (person);
CREATE TABLE chain_enrolment_messages (
    enrolment TEXT NOT NULL,
    seq INTEGER NOT NULL,
    side TEXT NOT NULL,
    body TEXT NOT NULL,
    PRIMARY KEY (enrolment, seq)
);
