-- A commit subscription gathers its successes into one summary unless it asked for each result (sc-10358).
ALTER TABLE subscriptions ADD COLUMN each_result INTEGER NOT NULL DEFAULT 0;
-- 1 once nothing more is owed to its session: its summary went, or it subscribed after every run had completed.
ALTER TABLE subscriptions ADD COLUMN summarized INTEGER NOT NULL DEFAULT 0;
