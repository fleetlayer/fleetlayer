-- Guest doors open on the plane signer (sc-9183, step 3): the signer holds the list of open doors and answers guest
-- joins only through them. `signer_open` is the control plane's copy of that list, refreshed every minute; a door
-- takes guests only while both its own `open` and `signer_open` say so, so a restore can't reopen a door.
ALTER TABLE peer_doors ADD COLUMN signer_open INTEGER NOT NULL DEFAULT 0;
-- A node's `role:` from node.yaml, as it said in `link/tools` (`interviewer`): the control plane refuses an interviewer
-- node everything but an interviewer's own methods.
ALTER TABLE node_tools ADD COLUMN role TEXT;
-- A door's interviewer nodes, named by an admin (comma-separated node names). A node named here is served only an
-- interviewer's methods whatever it says about itself, and its link is refused while it doesn't say `interviewer`.
ALTER TABLE peer_doors ADD COLUMN interviewers TEXT NOT NULL DEFAULT '';
