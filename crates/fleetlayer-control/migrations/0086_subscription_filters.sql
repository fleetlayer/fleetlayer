-- Filters on a subscription (sc-9345): only events of these kinds (a JSON array; [] is every kind), and CI results
-- only when they failed, timed out or didn't start.
ALTER TABLE subscriptions ADD COLUMN kinds TEXT NOT NULL DEFAULT '[]';
ALTER TABLE subscriptions ADD COLUMN failures INTEGER NOT NULL DEFAULT 0;
