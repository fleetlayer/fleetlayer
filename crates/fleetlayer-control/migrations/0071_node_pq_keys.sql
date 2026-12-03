-- Each node's post-quantum public key (age1pq1…, hybrid ML-KEM-768 + X25519), kept like public_key: the first one a
-- node presents, a different one refused until it's enrolled again (sc-9054).
ALTER TABLE nodes ADD COLUMN pq_public_key TEXT;
