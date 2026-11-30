-- A start a subscription is making, kept in its row so a restart picks it up: `queued` (to be made) or `waiting` (for
-- the person to approve it, request `start_approval`, since `start_waiting_since`), and the newest event it carries as
-- its first prompt. NULL state: none.
ALTER TABLE subscriptions ADD COLUMN start_state TEXT;
ALTER TABLE subscriptions ADD COLUMN start_event_id INTEGER;
ALTER TABLE subscriptions ADD COLUMN start_approval TEXT;
ALTER TABLE subscriptions ADD COLUMN start_waiting_since INTEGER;
