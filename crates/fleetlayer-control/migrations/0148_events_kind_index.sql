-- A commit's stored CI events by kind, from the last day: its CircleCI job results (failed_jobs_of_pending, sc-12555),
-- its GitHub commit statuses (commit_statuses, sc-12570) and the workflow runs heard on a branch (newer_commit). With
-- only `events_channel` (tenant, channel, id), SQLite walked every event of the `ci` channel and parsed each body for
-- each lookup, and the first two ran on every CircleCI commit status: hundreds of thousands of events, seconds each,
-- holding the commits lock while webhook deliveries queued behind it (the control plane's memory alarm, 14 Dec 2026).
-- With this index a lookup reads only that kind's events of the last day.
CREATE INDEX events_kind_at ON events (tenant, channel, kind, at);
