-- What a node says about itself in link/tools, kept across restarts and while it's offline, for the guest doors'
-- check that the plane signer doesn't run beside agents (sc-9183): a hash of its machine and Unix user, and how many
-- harnesses it can start sessions with. A guard against a mistake, not an attack: a node says these itself.
ALTER TABLE node_tools ADD COLUMN host_user TEXT;
ALTER TABLE node_tools ADD COLUMN harnesses INTEGER NOT NULL DEFAULT 0;
