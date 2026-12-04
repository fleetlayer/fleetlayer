-- A join token a provisioner mints for a machine is bound to the node key the provisioner placed on it (sc-9206):
-- only a node that proves it holds that key can trade it, so a token read in transit is useless to anyone else.
ALTER TABLE join_tokens ADD COLUMN public_key TEXT;
-- A challenge is answered again as it was while it holds, so asking again can't push a resume's proof back.
ALTER TABLE join_challenges ADD COLUMN sealed TEXT;
