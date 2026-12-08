-- One-time codes that pair a phone with a person, from a QR code `fleetlayer up` prints (sc-11018,
-- crate::pairing): only the code's hash, whose device it makes, until when, and who made it. Each is used up by the
-- one trade that redeems it, and expired ones are dropped whenever a code is made.
CREATE TABLE device_pairing (
    code_hash TEXT NOT NULL PRIMARY KEY,
    tenant TEXT NOT NULL,
    person TEXT NOT NULL,
    expires_at INTEGER NOT NULL,
    created_by TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
