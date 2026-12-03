-- What each node last said it shares (`link/tools`, as JSON: names, descriptions, folder names, whether each is
-- sensitive; never paths or programs). Kept so `acl add` and `acl apply`, which run as their own process, can tell
-- whether a rule grants a sensitive tool to someone else's agents (sc-9039).
CREATE TABLE node_tools (
    tenant TEXT NOT NULL,
    node TEXT NOT NULL,
    tools TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (tenant, node)
);
