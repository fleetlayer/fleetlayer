-- The "From <name> (<where>): " lines the control plane put in front of a person's say in a session on a node where
-- the speaker isn't the node's owner (`route::say_as_person`), so a session's timeline can name the speaker from data
-- (`speaker` on a `user` item) rather than trusting text anyone at the terminal could type.
CREATE TABLE say_names (
    tenant TEXT NOT NULL,
    node TEXT NOT NULL,
    prefix TEXT NOT NULL,
    person TEXT NOT NULL,
    name TEXT NOT NULL,
    via TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (tenant, node, prefix)
);
