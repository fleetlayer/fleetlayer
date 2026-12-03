-- Passkey uses, per sign-in session (sc-9087). A change to people or a chat share needs a recent use by the same
-- sign-in session that acts (the ID token's `sid`), never by the person anywhere: a real sign-in in one browser
-- mustn't make another session fresh. `held`: the passkey used waits for the operator's approval on the sign-in
-- machine (an invite added it), and never counts. `passkey`: the SHA-256 hex of its credential ID, for the audit.
-- The last use within a session wins. A report without a session (an older sign-in service) is kept under '', which
-- matches no session. The old per-person rows can't be tied to a session, so they go.
DROP TABLE passkey_uses;
CREATE TABLE passkey_uses (
    person TEXT NOT NULL,
    sid TEXT NOT NULL,
    held INTEGER NOT NULL DEFAULT 0,
    passkey TEXT,
    at INTEGER NOT NULL,
    PRIMARY KEY (person, sid)
);

-- The sign-in session a device token was issued from (its verified ID token's `sid`): the device's requests count a
-- passkey use only by that session. None for a device added from the command line.
ALTER TABLE devices ADD COLUMN sid TEXT;
