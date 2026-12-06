-- Machines an invite hands over (sc-10138): a JSON list of node names in the invite's tenant, whose owner becomes the
-- person who uses the invite, recorded as the inviter's change.
ALTER TABLE invites ADD COLUMN nodes TEXT NOT NULL DEFAULT '[]';
