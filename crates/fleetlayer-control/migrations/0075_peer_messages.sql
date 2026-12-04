-- Federation stage 3, part B: messages between connected fleets.
--
-- `trust` is this side's word about a peer: `peer` (joined with typed codes), `guest` (a public door) or `collaborator`
-- (a guest an admin promoted, while its plane signer agrees). `door` is the public door a guest came in by.
ALTER TABLE peers ADD COLUMN trust TEXT NOT NULL DEFAULT 'peer';
ALTER TABLE peers ADD COLUMN door TEXT;

-- One of this plane's agents and one named agent of one peer, with what each may do (both sides keep their own),
-- keyed by the peer's plane ID, so a plane joined later under the same name inherits nothing.
-- `send`: start (may write first), reply (only within 24 hours of the remote agent's last delivered message), none.
-- `receive`: whether the remote agent may write to the local one. A pair whose plane is '' is a local one an admin made
-- for a contained agent (the front desk may write to cigen): what it sends arrives framed as outside data.
-- `local_node` is the local agent's node: every caller on that node counts as the agent (the node is the trust
-- boundary). `privileged` and `shared` keep the reasons given to pair an agent on a privileged or shared node.
CREATE TABLE peer_pairs (
    tenant TEXT NOT NULL,
    plane TEXT NOT NULL,
    local TEXT NOT NULL,
    local_node TEXT NOT NULL,
    remote TEXT NOT NULL,
    send TEXT NOT NULL,
    receive INTEGER NOT NULL,
    privileged TEXT,
    shared TEXT,
    created_by TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (tenant, plane, local, remote)
);
CREATE INDEX peer_pairs_by_node ON peer_pairs (tenant, local_node);

-- A local agent opened to a trust level (`collaborators`, or `guests:<door>`): any agent of a peer at that level may
-- write to it, and it may reply within 24 hours. Its node is contained like a paired agent's.
CREATE TABLE peer_opened (
    tenant TEXT NOT NULL,
    local TEXT NOT NULL,
    local_node TEXT NOT NULL,
    level TEXT NOT NULL,
    privileged TEXT,
    shared TEXT,
    created_by TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (tenant, local, level)
);
CREATE INDEX peer_opened_by_node ON peer_opened (tenant, local_node);

-- What each node shares to run (`link/tools`' commands), beside its tools, for the check of agents paired with peers.
ALTER TABLE node_tools ADD COLUMN commands TEXT NOT NULL DEFAULT '[]';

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

-- Each message across one pair, for the per-pair limits: by peer plane, the pair (`local|remote`) and direction (`in`,
-- `out`). A peer's own hourly limit is counted in memory, before any of this.
CREATE TABLE peer_counts (
    tenant TEXT NOT NULL,
    plane TEXT NOT NULL,
    pair TEXT NOT NULL,
    dir TEXT NOT NULL,
    at INTEGER NOT NULL
);
CREATE INDEX peer_counts_by_pair ON peer_counts (plane, pair, dir, at);
CREATE INDEX peer_counts_by_at ON peer_counts (at);

-- Federation IDs seen, so a repeated one is answered from the record and never delivered twice (kept a week).
CREATE TABLE peer_fx (
    fx TEXT NOT NULL,
    plane TEXT NOT NULL,
    result TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (plane, fx)
);
CREATE INDEX peer_fx_by_at ON peer_fx (at);

-- The plane's key for the HMACs in records about peers (a message's hash, a name no pair matched): random, made once.
CREATE TABLE peer_keys (
    name TEXT PRIMARY KEY,
    key TEXT NOT NULL
);
