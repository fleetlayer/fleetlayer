-- The commit a node's build was made from (`fleetlayer_protocol::build`), from its hello: what tells one build of a
-- version from the next for a fleet that follows main (sc-8599). NULL: a node that doesn't say, or doesn't know.
ALTER TABLE nodes ADD COLUMN build_commit TEXT;
