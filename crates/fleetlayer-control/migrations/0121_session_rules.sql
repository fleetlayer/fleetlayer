-- A tenant's rules for single sessions, signed by one of the plane root's admins (sc-10590, docs/envelopes.md): the
-- newest signature of each set of rules, by the set's hash. Only the set the policy in force holds is passed on.
CREATE TABLE session_rules (
    tenant TEXT NOT NULL,
    hash TEXT NOT NULL,
    body TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (tenant, hash)
);
