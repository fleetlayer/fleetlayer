-- A pairing code is marked used rather than deleted, and kept a day after it expires, so a refused pairing can say
-- whether its code was used, expired or never made (sc-12507).
ALTER TABLE device_pairing ADD COLUMN used_at INTEGER;
-- When a refused try of this code was first audited: later tries are only logged, so a code someone has seen once
-- can't fill its tenant's audit log.
ALTER TABLE device_pairing ADD COLUMN refused_at INTEGER;
