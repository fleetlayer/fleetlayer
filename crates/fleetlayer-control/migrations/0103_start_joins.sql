-- Join tokens that `join_at_start` in control.yaml has added a node with (sc-9507). A token in the settings stays
-- there after the node joins, so the node is added with it only once: if the node is later removed, a restart doesn't
-- add it again for whoever else has read that token.
CREATE TABLE start_joins (
    tenant TEXT NOT NULL,
    token_hash TEXT NOT NULL,
    node TEXT NOT NULL,
    added_at INTEGER NOT NULL,
    PRIMARY KEY (tenant, token_hash)
);
