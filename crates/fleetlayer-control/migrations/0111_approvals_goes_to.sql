-- Who decides a request (sc-10116): `person:<handle>` or `team:<name>`, the owner of what it's about; NULL for the
-- tenant's admins (requests filed before this, and those about the tenant's own or nobody's things).
ALTER TABLE approvals ADD COLUMN goes_to TEXT;
