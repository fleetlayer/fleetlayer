-- Session shares (sc-9038): a share may now open one session (`session:<session id>@<node>`) as well as a page, to a
-- person or to a team (its members as they change). `person` becomes optional, so the table is rebuilt: exactly one of
-- `person` and `team` is set. `agents`: a `read` share also reaches the agents on nodes the grantee owns.
CREATE TABLE shares_new (
    id TEXT PRIMARY KEY,
    tenant TEXT NOT NULL,
    person TEXT,
    team TEXT,
    verb TEXT NOT NULL,
    target TEXT NOT NULL,
    by TEXT NOT NULL,
    why TEXT,
    created_at INTEGER NOT NULL,
    until INTEGER,
    ended_at INTEGER,
    ended_by TEXT,
    session TEXT,
    agents INTEGER NOT NULL DEFAULT 0,
    CHECK ((person IS NULL) <> (team IS NULL))
);
INSERT INTO shares_new (id, tenant, person, verb, target, by, why, created_at, until, ended_at, ended_by, session)
    SELECT id, tenant, person, verb, target, by, why, created_at, until, ended_at, ended_by, session FROM shares;
DROP TABLE shares;
ALTER TABLE shares_new RENAME TO shares;
CREATE INDEX shares_lookup ON shares (tenant, person, target, ended_at);
CREATE INDEX shares_target ON shares (tenant, target, ended_at);
