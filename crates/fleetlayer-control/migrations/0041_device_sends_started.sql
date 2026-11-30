-- When the current try of a message began (a retry of one left in the input box starts again): how long a repeat
-- waits for it is timed from here.
ALTER TABLE device_sends ADD COLUMN started_at INTEGER;
