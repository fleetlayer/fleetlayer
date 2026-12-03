-- The plane's own identity as last accepted from its signer (federation stage 1): its ID and the history its card
-- carried. A new card must keep the same ID and extend this history, so a card rolled back to an older history is
-- refused, across restarts.
CREATE TABLE plane_identity (
    tenant TEXT PRIMARY KEY,
    plane_id TEXT NOT NULL,
    history TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);
