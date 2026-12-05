-- How a subscription was granted (sc-9905): 1 when an admin made it for its target (`fleetlayer-control subscribe`),
-- which keeps delivering whatever the target's own grants; 0 when the target made it under its own `subscribe` grant,
-- which is decided again at each delivery, so revoking the grant stops it.
ALTER TABLE subscriptions ADD COLUMN admin_made INTEGER NOT NULL DEFAULT 0;
-- Rows made before this can't be told apart (an admin's and a session's both record the session), so they keep
-- delivering as they did: a session's own becomes subject to its grant the next time it subscribes again.
UPDATE subscriptions SET admin_made = 1;
