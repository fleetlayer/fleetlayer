-- Keys on a person's own device that decide requests: a Mac's Touch ID, through the Fleetlayer Approve app
-- (`approvers.rs`). Each holds two P-256 public keys (X9.63, base64) whose private halves never leave the device's
-- Secure Enclave: `sign_key` signs decisions and works only after a fingerprint; `read_key` signs reads of a request's
-- details, with no fingerprint. A key is `pending` until its person approves its enrolment with their passkey, then
-- `active`, and `removed` for good.
CREATE TABLE approver_keys (
    tenant TEXT NOT NULL,
    id TEXT NOT NULL,
    handle TEXT NOT NULL,
    person TEXT,
    name TEXT NOT NULL,
    node TEXT NOT NULL,
    sign_key TEXT NOT NULL,
    read_key TEXT NOT NULL,
    status TEXT NOT NULL,
    request TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    activated_at INTEGER,
    removed_at INTEGER,
    last_used_at INTEGER,
    PRIMARY KEY (tenant, id)
);
CREATE INDEX approver_keys_handle ON approver_keys (tenant, handle, status);
