-- A commit subscription's deadline (sc-8180): when no result has come by then (a webhook delivery lost while the
-- control plane restarted, a run that never reports), the session is told and the subscription ends. NULL: none.
ALTER TABLE subscriptions ADD COLUMN expires_at INTEGER;
-- How long it waits from the last time one of its runs started (a re-run moves the deadline on).
ALTER TABLE subscriptions ADD COLUMN within_secs INTEGER;
