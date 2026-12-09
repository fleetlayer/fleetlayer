-- Needs you (sc-11405): what one person has snoozed. `item` is Needs you's ID for it (`form:<node>:<session>:<form>`,
-- `prompt:<node>:<session>` or an approval's `ap_…`). Snoozed until `until_ms` (milliseconds), or with `until_ms`
-- NULL and `desk` 1, until they're at their desk. Rows whose time has passed are dropped when the list is read.
CREATE TABLE todo_snoozes (
    tenant TEXT NOT NULL,
    person TEXT NOT NULL,
    item TEXT NOT NULL,
    until_ms INTEGER,
    desk INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (tenant, person, item)
);
