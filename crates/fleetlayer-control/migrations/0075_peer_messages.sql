-- Federation stage 3, part B: messages between connected fleets.
--
-- `trust` is this side's word about a peer: `peer` (joined with typed codes), `guest` (a public door) or `collaborator`
-- (a guest an admin promoted, while its plane signer agrees). `door` is the public door a guest came in by.
ALTER TABLE peers ADD COLUMN trust TEXT NOT NULL DEFAULT 'peer';
ALTER TABLE peers ADD COLUMN door TEXT;

-- One of this plane's agents and one named agent of one peer, with what each may do (both sides keep their own).
-- `send`: start (may write first), reply (only within 24 hours of the remote agent's last delivered message), none.
-- `receive`: whether the remote agent may write to the local one. A pair whose peer is '' is a local one an admin made
-- for an opened agent (the front desk may write to cigen): what it sends arrives framed as outside data.
CREATE TABLE peer_pairs (
    tenant TEXT NOT NULL,
    peer TEXT NOT NULL,
    local TEXT NOT NULL,
    remote TEXT NOT NULL,
    send TEXT NOT NULL,
    receive INTEGER NOT NULL,
    why TEXT,
    privileged INTEGER NOT NULL DEFAULT 0,
    created_by TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (tenant, peer, local, remote)
);

-- A local agent opened to a trust level (`collaborators`, or `guests:<door>`): any agent of a peer at that level may
-- write to it, and it may reply within 24 hours. It may not write to local sessions, start sessions or publish events,
-- except through a local pair.
CREATE TABLE peer_opened (
    tenant TEXT NOT NULL,
    local TEXT NOT NULL,
    level TEXT NOT NULL,
    why TEXT,
    privileged INTEGER NOT NULL DEFAULT 0,
    created_by TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (tenant, local, level)
);

-- Delivered messages from a peer's agent to a local one: the local agent may reply within 24 hours. Kept by the peer's
-- plane ID and both names; never opened by what the peer says.
CREATE TABLE peer_replies (
    tenant TEXT NOT NULL,
    plane TEXT NOT NULL,
    remote TEXT NOT NULL,
    local TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (tenant, plane, remote, local)
);

-- Each message across, for the limits: by peer plane, the pair (`local|remote`), direction (`in`, `out`) and whether
-- it was refused.
CREATE TABLE peer_counts (
    tenant TEXT NOT NULL,
    plane TEXT NOT NULL,
    pair TEXT NOT NULL,
    dir TEXT NOT NULL,
    at INTEGER NOT NULL
);
CREATE INDEX peer_counts_by_plane ON peer_counts (plane, dir, at);

-- Federation IDs seen, so a repeated one is answered from the record and never delivered twice (kept a week).
CREATE TABLE peer_fx (
    fx TEXT NOT NULL,
    plane TEXT NOT NULL,
    result TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (plane, fx)
);

-- The plane's key for the HMACs in records about peers (a message's hash, a name no pair matched): random, made once.
CREATE TABLE peer_keys (
    name TEXT PRIMARY KEY,
    key TEXT NOT NULL
);
