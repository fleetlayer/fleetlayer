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

-- A strong request for a sensitive tool (sc-9039, review): `owner` is the tool's owner (person:<handle>, team:<name>,
-- tenant, or '' for nobody), who may approve it besides the tenant's admins; `agent_detail` is the agent's own text
-- (its tool call or reason), kept apart from the `detail` Fleetlayer wrote.
ALTER TABLE approvals ADD COLUMN owner TEXT;
ALTER TABLE approvals ADD COLUMN agent_detail TEXT;

-- A version 1 allow rule given with --confirm-sensitive: only such a rule gives a sensitive tool to someone else's
-- agents.
ALTER TABLE acl_rules ADD COLUMN confirm_sensitive INTEGER NOT NULL DEFAULT 0;
