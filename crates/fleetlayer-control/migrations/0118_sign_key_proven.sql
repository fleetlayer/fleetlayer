-- A node whose hello proved it holds its sign key (sc-10343): from then on every hello of its must, so a copied node
-- token, with the node's public keys replayed, links as nothing. Before its first proof the node may be a build that
-- can't make one, which must still link to update.
ALTER TABLE nodes ADD COLUMN sign_key_proven INTEGER NOT NULL DEFAULT 0;
