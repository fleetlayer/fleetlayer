-- Agents propose fleet instructions (sc-8162 P2); an admin approves each with Touch ID, Face ID or their passkey.
CREATE TABLE instruction_proposals (
    tenant TEXT NOT NULL,
    id TEXT NOT NULL,
    -- The proposing session, `<tab>@<node>`.
    by TEXT NOT NULL,
    part TEXT NOT NULL,
    -- The part's version the text was written against.
    base INTEGER NOT NULL,
    text TEXT NOT NULL,
    why TEXT NOT NULL,
    at INTEGER NOT NULL,
    -- pending, applied, refused, stale, lapsed, withdrawn
    status TEXT NOT NULL DEFAULT 'pending',
    -- The approval request it filed, and what came of it.
    approval TEXT NOT NULL,
    outcome TEXT,
    PRIMARY KEY (tenant, id)
);
CREATE INDEX instruction_proposals_pending ON instruction_proposals (tenant, status, by);
-- Sessions whose messages are delivered as outside data may propose only when a person allows it here (a pattern:
-- `<tab>@<node>` with *, or a policy term such as `role:<name>`).
CREATE TABLE instruction_proposers (
    tenant TEXT NOT NULL,
    pattern TEXT NOT NULL,
    by TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (tenant, pattern)
);
-- Who wrote a request's detail: NULL for the agent that asked (its own words), `fleetlayer` for one the control plane
-- built from what it stored (a proposal's diff and text), which the apps show as such.
ALTER TABLE approvals ADD COLUMN detail_by TEXT;
