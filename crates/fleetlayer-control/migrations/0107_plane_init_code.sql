-- The setup code a plane set up by its owner's app was initialised with (`POST /v1/plane/init`, sc-9507): its
-- SHA-256, recorded before the signer is asked, so a plane never has keys without it. Only that code makes the root's
-- version 1 afterwards: someone holding another valid code (a replaced one) can't make the root of a plane its owner
-- initialised, and an owner can't be given a root over a plane someone else initialised first. Another code moves it
-- only once the signer accepts that request, which takes the owner's recovery key.
CREATE TABLE plane_init (
    tenant TEXT PRIMARY KEY NOT NULL,
    code_hash TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

-- The plane's last card from its signer (signed, public), so a control plane that restarts or moves has it at once
-- instead of reporting "no card yet" until its signer answers (a signer on a node that's down).
ALTER TABLE plane_identity ADD COLUMN card TEXT;
