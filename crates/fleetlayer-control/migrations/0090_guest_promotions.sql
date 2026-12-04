-- Promoting a guest from the person's approver device (sc-9359): each request, the plane signer's challenge it was
-- filed for, and how it ended. The signer checks the approval itself; this only carries it there.
CREATE TABLE guest_promotions (
    tenant TEXT NOT NULL,
    id TEXT NOT NULL,
    name TEXT NOT NULL,
    plane TEXT NOT NULL,
    challenge TEXT NOT NULL,
    approval TEXT NOT NULL,
    by TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    outcome TEXT,
    at INTEGER NOT NULL,
    PRIMARY KEY (tenant, id)
);
CREATE INDEX guest_promotions_pending ON guest_promotions (status);
