-- Guests (federation stage 3, sc-9183): public doors another plane can join through with no codes.
--
-- A door's name is its URL (`/join/<door>`), so it's unique across the deployment. `open`: whether it takes new guests
-- (closing keeps those who joined). `message`: one line shown to anyone who asks at the door.
CREATE TABLE peer_doors (
    door TEXT PRIMARY KEY,
    tenant TEXT NOT NULL,
    open INTEGER NOT NULL,
    message TEXT,
    -- Leading zero bits of the proof of work a guest join must bring (0: none).
    pow INTEGER NOT NULL DEFAULT 0,
    created_by TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

-- Guest joins by source address (an IPv6 /64) and its wider block (an IPv6 /48, an IPv4 /24), kept a day.
CREATE TABLE peer_guest_sources (
    source TEXT NOT NULL,
    block TEXT NOT NULL,
    at INTEGER NOT NULL
);
CREATE INDEX peer_guest_sources_by ON peer_guest_sources (source, at);
CREATE INDEX peer_guest_sources_by_block ON peer_guest_sources (block, at);

-- A guest's source address and block (its active guests are capped by each), and when a removed guest or joined peer
-- was forgotten on the signer.
ALTER TABLE peers ADD COLUMN source TEXT;
ALTER TABLE peers ADD COLUMN block TEXT;
ALTER TABLE peers ADD COLUMN signer_forgotten INTEGER;

-- peers.trust gains `joined`: a plane this one joined by its public door. Its agents may write to the paired agents
-- there and hear back only from agents they wrote to in the last 24 hours. Guests and `joined` peers expire at
-- `expires_at` (48 hours) unless promoted.
