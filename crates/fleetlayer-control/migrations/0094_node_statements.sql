-- Statements nodes sign into the audit log (sc-9496, docs/access-control.md): each node's Ed25519 sign key, kept the
-- first time its hello names one like its age keys, and which audit row each of its statements became, so a statement
-- sent again gets the receipt it already has and an older one is refused. Every sign key a node has had stays in
-- node_sign_keys (by its kid, the entry's actor kid), so `audit verify` checks statements signed before a re-enrolment.
ALTER TABLE nodes ADD COLUMN sign_key TEXT;
CREATE TABLE node_statements (
    tenant TEXT NOT NULL,
    node TEXT NOT NULL,
    seq INTEGER NOT NULL,
    idx INTEGER NOT NULL,
    signed BLOB NOT NULL,
    PRIMARY KEY (tenant, node, seq)
);
CREATE TABLE node_sign_keys (
    tenant TEXT NOT NULL,
    node TEXT NOT NULL,
    kid TEXT NOT NULL,
    key TEXT NOT NULL,
    first_seen INTEGER NOT NULL,
    PRIMARY KEY (tenant, node, kid)
);
