-- Fleet instructions (sc-8162): the text an admin sets for the tenant's agents, in parts (`everyone`, `node:<pattern>`).
-- Every change is a new version of the whole set; nodes report the version they wrote.
CREATE TABLE instruction_versions (
    tenant TEXT NOT NULL,
    version INTEGER NOT NULL,
    part TEXT NOT NULL,
    -- NULL: the part was cleared in this version.
    text TEXT,
    by TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (tenant, version)
);
CREATE TABLE instruction_parts (
    tenant TEXT NOT NULL,
    part TEXT NOT NULL,
    text TEXT NOT NULL,
    PRIMARY KEY (tenant, part)
);
CREATE TABLE instruction_applied (
    tenant TEXT NOT NULL,
    node TEXT NOT NULL,
    -- The version the node last wrote, and when; the latest failure to send it a newer one.
    version INTEGER NOT NULL DEFAULT 0,
    at INTEGER,
    tried_at INTEGER,
    error TEXT,
    PRIMARY KEY (tenant, node)
);
