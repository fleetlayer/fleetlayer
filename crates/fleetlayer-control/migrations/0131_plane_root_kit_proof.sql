-- The kit proof version 1 came with on a plane its owner's app set up (sc-10810, docs/plane-root.md): kept with that
-- version and served with the chain, so clients can check the root was made from the kit the plane's card names.
ALTER TABLE plane_root ADD COLUMN kit_proof TEXT;
