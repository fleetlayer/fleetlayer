-- Support access windows (sc-10773, crate::support): a hosted plane's support staff read its metadata only in a window
-- an owner's device approved. Each window is also an approval of the same ID (verb `open`, target
-- `support-window:<id>`), whose decision opens it; these rows keep what the staff member signed and how it ended.
CREATE TABLE support_windows (
    tenant TEXT NOT NULL DEFAULT 'default',
    id TEXT PRIMARY KEY,
    staff TEXT NOT NULL,
    staff_name TEXT NOT NULL,
    agent INTEGER NOT NULL,
    -- The staff key (Ed25519, base64url), its fingerprint, and when its certificate runs out (Unix seconds).
    key TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    cert_not_after INTEGER NOT NULL,
    ticket TEXT NOT NULL,
    reason TEXT NOT NULL,
    minutes INTEGER NOT NULL,
    -- The signed ask's nonce: one ask makes at most one window.
    ask_nonce TEXT NOT NULL UNIQUE,
    asked_at INTEGER NOT NULL,
    closed_at INTEGER,
    -- owner, staff or unsigned.
    closed_by TEXT,
    -- 1 while the window may be waiting or open, cleared once it has ended: the index below allows one such window per
    -- tenant, so two asks racing can't both make one.
    active INTEGER
);
CREATE UNIQUE INDEX support_windows_one_active ON support_windows (tenant) WHERE active = 1;
CREATE INDEX support_windows_by_key ON support_windows (fingerprint, asked_at);

-- The support CAs an owner's device approved (`support.ca` in the settings is only a proposal until then).
CREATE TABLE support_cas (
    tenant TEXT NOT NULL DEFAULT 'default',
    key TEXT NOT NULL,
    approval TEXT NOT NULL,
    pinned_at INTEGER NOT NULL,
    PRIMARY KEY (tenant, key)
);

-- Every staff key fingerprint the settings ever named as revoked: kept, so taking one off the list revokes nothing back.
CREATE TABLE support_revoked (
    fingerprint TEXT PRIMARY KEY,
    seen_at INTEGER NOT NULL
);

-- Nonces of signed reads and closes, per window, for a few minutes: a signed request is good once.
CREATE TABLE support_nonces (
    window TEXT NOT NULL,
    nonce TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (window, nonce)
);
