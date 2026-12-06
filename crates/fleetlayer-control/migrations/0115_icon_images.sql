-- Pictures for sessions' icons, fetched and re-encoded by the plane (sc-10224): the apps load them from here, never
-- from the address an agent gave, and an icon rule keeps where its picture came from (for the audit log and the agent
-- that set it) but shows viewers only the copy.
ALTER TABLE icon_rules ADD COLUMN source TEXT;
ALTER TABLE icon_rules ADD COLUMN image TEXT;

CREATE TABLE icon_images (
    tenant TEXT NOT NULL,
    hash TEXT NOT NULL,
    png BLOB NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (tenant, hash)
);
