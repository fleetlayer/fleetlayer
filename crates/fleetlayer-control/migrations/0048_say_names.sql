-- Each say the control plane named its speaker in ("From <name> (<where>): " in front, `route::say_as_person_via`):
-- on a node the speaker doesn't own. A session's timeline names the speaker of a `user` item only when its text is one
-- of these, so a line typed at the terminal that merely looks like one shows as plain text. Kept 30 days.
CREATE TABLE named_says (
    tenant TEXT NOT NULL,
    node TEXT NOT NULL,
    text TEXT NOT NULL,
    person TEXT NOT NULL,
    name TEXT NOT NULL,
    via TEXT NOT NULL,
    at INTEGER NOT NULL
);
CREATE INDEX named_says_lookup ON named_says (tenant, node, at);
