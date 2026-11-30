-- Things opened to one named person by someone who may share them (`shares.rs`): for now only pages
-- (`page:<space>/<folder>`), read only. `person` is the person's ID, never a handle, so a handle given to someone else
-- later never inherits a share. `by` is the sharer: a person's ID, or an agent (`<tab>@<node>`). Times in ms.
CREATE TABLE shares (
    id TEXT PRIMARY KEY,
    tenant TEXT NOT NULL,
    person TEXT NOT NULL,
    verb TEXT NOT NULL,
    target TEXT NOT NULL,
    by TEXT NOT NULL,
    why TEXT,
    created_at INTEGER NOT NULL,
    until INTEGER,
    ended_at INTEGER,
    ended_by TEXT
);
CREATE INDEX shares_lookup ON shares (tenant, person, target, ended_at);
CREATE INDEX shares_target ON shares (tenant, target, ended_at);
