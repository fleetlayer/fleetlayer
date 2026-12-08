-- A node's card under a chain invite (`link/chain_card`, docs/device-chains.md "A node joins your chain"), until the
-- person's device adds it: which node sent it, by the invite's ID (derived from a key only the device and the node
-- hold), the node's sign key's kid, and the node's tag under that key, with how often a pending link was sent for it
-- (each makes the node replay the chain: a few at most). Dropped once used, or after a day; one per node.
CREATE TABLE chain_cards (
    invite TEXT NOT NULL PRIMARY KEY,
    tenant TEXT NOT NULL,
    node TEXT NOT NULL,
    sign_kid TEXT NOT NULL,
    card TEXT NOT NULL,
    tag TEXT NOT NULL,
    received_at INTEGER NOT NULL,
    tries INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX chain_cards_kid ON chain_cards (sign_kid);
