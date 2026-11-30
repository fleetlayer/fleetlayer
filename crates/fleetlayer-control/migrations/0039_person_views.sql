-- How one person likes their fleet shown, the same on every device of theirs: an icon for a session, their own groups
-- of sessions. One JSON document per person (`{icons, groups}`), replaced whole; `rev` goes up with every change so
-- two devices can't overwrite each other unseen. Only that person reads or writes it.
CREATE TABLE person_views (
    tenant TEXT NOT NULL,
    person TEXT NOT NULL,
    rev INTEGER NOT NULL,
    doc TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (tenant, person)
);
