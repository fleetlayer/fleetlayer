-- Drained nodes (sc-9203, `fleetlayer node drain`): a drained node starts no session until it's undrained, and the
-- nodes' room (room.rs) never names it. Kept across restarts: a node paused for the night stays drained.
CREATE TABLE node_drains (
    tenant TEXT NOT NULL,
    node TEXT NOT NULL,
    -- Who drained it: `<tab>@<node>`, `-@<node>` or `person:<handle>`.
    by_who TEXT NOT NULL,
    reason TEXT,
    since INTEGER NOT NULL,
    PRIMARY KEY (tenant, node)
);
