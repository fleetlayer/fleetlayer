-- The reply window by session ID (sc-9581 step 1): from_subject and to_subject hold `<session id>@<node>` when the
-- subject is a session the plane knows, so a renamed session keeps its replies and a new session that takes an old tab
-- name doesn't inherit them. The names they were written under are kept beside them, for `acl suggest`, while names
-- are in the clear.
ALTER TABLE message_log ADD COLUMN from_label TEXT;
ALTER TABLE message_log ADD COLUMN to_label TEXT;
