-- A subscription that starts its session when an event comes and the session isn't running (starts.rs): whether it
-- does, the folder and harness for a fresh start, and its record: when it last started it (at most once in ten
-- minutes), how many times, and the last start that failed.
ALTER TABLE subscriptions ADD COLUMN start INTEGER NOT NULL DEFAULT 0;
ALTER TABLE subscriptions ADD COLUMN start_cwd TEXT;
ALTER TABLE subscriptions ADD COLUMN start_harness TEXT;
ALTER TABLE subscriptions ADD COLUMN starts INTEGER NOT NULL DEFAULT 0;
ALTER TABLE subscriptions ADD COLUMN last_start_at INTEGER;
ALTER TABLE subscriptions ADD COLUMN last_start_error TEXT;
ALTER TABLE subscriptions ADD COLUMN last_start_error_at INTEGER;
-- The folder each tab name's session worked in, kept once the session ends: a start resumes only a session that
-- worked in the subscription's folder (tab names get reused for unrelated work).
ALTER TABLE session_names ADD COLUMN cwd TEXT;
