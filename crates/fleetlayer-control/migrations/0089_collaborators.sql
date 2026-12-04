-- A collaborator demoted here, waiting for the plane signer to demote it too (sc-9183, step 3b): until it has, the
-- reconcile doesn't take the signer's word that it's a collaborator.
ALTER TABLE peers ADD COLUMN signer_demote INTEGER NOT NULL DEFAULT 0;
