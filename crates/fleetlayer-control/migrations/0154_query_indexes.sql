-- Indexes for queries that scanned whole tables on every run (sc-13078). On a 1.2 GB database the control plane spent
-- more than a core on them.
-- The summaries feed (`summaries::feed`), which programs poll every minute: records written after a cursor.
CREATE INDEX summaries_feed ON summaries (tenant, written_at);
-- The history's hourly thinning and deleting (`readings::prune_history`), by age alone.
CREATE INDEX reading_history_age ON reading_history (at);
