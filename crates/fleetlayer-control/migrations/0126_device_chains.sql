-- Device chains (sc-9493, docs/device-chains.md): each person's chain of signed links, and the plane's own. The control
-- plane checks a link extends the chain before storing it; it can't sign one.
CREATE TABLE device_chains (
    chain TEXT NOT NULL,
    seq INTEGER NOT NULL,
    body TEXT NOT NULL,
    accepted_at INTEGER NOT NULL,
    -- The link's date when a root admin signed it: the root's next version must be dated after every one.
    admin_at INTEGER,
    PRIMARY KEY (chain, seq)
);
-- One chain per owner: `person:<ID>` or `plane`, with where its latest link left it (`fleetlayer_plane::chain::State`
-- as JSON), against which the next link is checked.
CREATE TABLE chain_owners (
    chain TEXT NOT NULL PRIMARY KEY,
    owner TEXT NOT NULL UNIQUE,
    state TEXT NOT NULL
);
-- The keys live on each chain as its latest link left them, rewritten in the transaction that takes a link. `login`:
-- the key may sign in (a phone, Mac or command line's signing key, or a login key).
CREATE TABLE chain_keys (
    chain TEXT NOT NULL,
    kid TEXT NOT NULL,
    kind TEXT NOT NULL,
    login INTEGER NOT NULL,
    PRIMARY KEY (chain, kid)
);
-- Sign-in challenges already used, kept until they expire (a challenge itself is stateless: its MAC proves it). Only
-- their SHA-256 is kept.
CREATE TABLE chain_challenges (
    hash TEXT NOT NULL PRIMARY KEY,
    expires_at INTEGER NOT NULL
);
CREATE INDEX chain_challenges_expiry ON chain_challenges (expires_at);
-- A device token earned with a chain key names it, and works only while that key is live (`chain_keys`).
ALTER TABLE devices ADD COLUMN chain TEXT;
ALTER TABLE devices ADD COLUMN chain_kid TEXT;
CREATE INDEX devices_chain ON devices (chain, chain_kid);
