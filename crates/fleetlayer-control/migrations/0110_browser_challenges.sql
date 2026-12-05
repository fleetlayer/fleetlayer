-- Browser key sign-in challenges (sc-9994): single use, for one key, a minute at most. Only their SHA-256 is kept.
CREATE TABLE browser_challenges (
    hash TEXT NOT NULL PRIMARY KEY,
    kid TEXT NOT NULL,
    expires_at INTEGER NOT NULL
);
CREATE INDEX browser_challenges_kid ON browser_challenges (kid, expires_at);
