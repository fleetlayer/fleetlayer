-- Machines on demand (sc-9206): nodes a provisioner (the machines plugin) made for its machines, under the policy's
-- `provisioners:`. Owned by the profile's team (nodes.owner), shared with the caller of the gated call that made it
-- (requested_by). The plane sets this, never the node: `machine:<provisioner>/<profile>` in rules matches it.
CREATE TABLE provisioned_nodes (
    tenant TEXT NOT NULL,
    node TEXT NOT NULL,
    provisioner TEXT NOT NULL,
    profile TEXT NOT NULL,
    team TEXT NOT NULL,
    requested_by TEXT,
    created_at INTEGER NOT NULL,
    -- Set while its machine is paused: its token stops working, its key stays pinned.
    suspended_at INTEGER,
    PRIMARY KEY (tenant, node)
);

-- Allowed calls on a provisioner's tool, so it can cite one for each node or join token it asks for: a stolen
-- provisioner token alone can't mint a node. Each is used at most once; kept a day.
CREATE TABLE gated_calls (
    tenant TEXT NOT NULL,
    id TEXT NOT NULL PRIMARY KEY,
    server_node TEXT NOT NULL,
    tool TEXT NOT NULL,
    caller TEXT NOT NULL,
    targets TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    used_at INTEGER
);
CREATE INDEX gated_calls_created ON gated_calls (created_at);

-- A join that presents the key already pinned for a provisioned node: a nonce sealed to that key, bound to the join
-- token, which the node decrypts to prove it holds the key and keep its enrolment. Kept five minutes.
CREATE TABLE join_challenges (
    token_hash TEXT NOT NULL PRIMARY KEY,
    nonce_hash TEXT NOT NULL,
    expires_at INTEGER NOT NULL
);
