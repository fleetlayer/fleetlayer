-- How each person likes to be told of what concerns them (sc-8618): per kind of notice (`shared`, `mentioned`), the
-- routes they chose (a JSON array of `slack` and `email`; empty: none). A person with no row for a kind never chose,
-- and gets the default: one route, Slack where it reaches them, else email. Only that person reads or writes theirs.
CREATE TABLE notification_routes (
    tenant TEXT NOT NULL,
    person TEXT NOT NULL,
    kind TEXT NOT NULL,
    routes TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (tenant, person, kind)
);
