-- Every signed version of a tenant's access policy (sc-9495, docs/access-control.md, "Signed policy"): each names the
-- one before by hash, signed by an admin of the plane root. Once a tenant has one, its newest decides.
CREATE TABLE signed_policies (
    tenant TEXT NOT NULL,
    version INTEGER NOT NULL,
    hash TEXT NOT NULL,
    body TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (tenant, version)
);
