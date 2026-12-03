-- Connected fleets (federation stage 2): invites to join another plane, and the planes joined.
--
-- An invite is kept by a hash of its secret, never the secret, and is used once.
CREATE TABLE peer_invites (
    id TEXT PRIMARY KEY,
    tenant TEXT NOT NULL,
    name TEXT NOT NULL,
    created_by TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    used_at INTEGER
);

-- One row per join. `role` is this plane's side of it (inviter or joiner); `history` is the peer's key history as
-- pinned at the join and extended since (a new card must extend it); `card` is its last public card; `transcript` is
-- the join's transcript, from which both sides' codes come. A pending peer has no link and expires at `expires_at`.
CREATE TABLE peers (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    tenant TEXT NOT NULL,
    name TEXT NOT NULL,
    plane_id TEXT NOT NULL,
    role TEXT NOT NULL,
    state TEXT NOT NULL,
    history TEXT NOT NULL,
    card TEXT NOT NULL,
    transcript TEXT NOT NULL,
    address TEXT,
    confirmed_by TEXT,
    confirmed_at INTEGER,
    suspended_reason TEXT,
    created_by TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    expires_at INTEGER
);
-- A name is taken once per tenant, and a plane is joined once in the whole deployment (it belongs to one tenant),
-- among peers not removed.
CREATE UNIQUE INDEX peers_name ON peers (tenant, name) WHERE state != 'removed';
CREATE UNIQUE INDEX peers_plane ON peers (plane_id) WHERE state != 'removed';
