-- Settings of the running control plane that its other commands (acl apply from a shell, with only --db) must follow:
-- `sealed_names` (sc-9581), written at each start.
CREATE TABLE plane_flags (
    name TEXT NOT NULL PRIMARY KEY,
    value INTEGER NOT NULL
);
