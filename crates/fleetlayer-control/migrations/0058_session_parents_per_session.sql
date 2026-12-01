-- A start is its session's, not its tab's (sc-8109): another session starting in a tab of the same name no longer
-- replaces the start of the session that had it. A tab may hold several sessions' starts; each session keeps one.
DROP INDEX session_parents_child;
CREATE INDEX session_parents_tab ON session_parents (tenant, child_node, child_tab);
-- The sessions already listed in the tab when a start was recorded without its session ID: never taken for the
-- session it started (one already running in a tab of the same name isn't the starter's child). A JSON array.
ALTER TABLE session_parents ADD COLUMN listed_at_start TEXT;
-- Where a start's session ID came from: 'start' (the start's own answer, or the node's report of its own start),
-- 'adopted' (filled in later from a session found in its tab: a guess, good enough for notices, never for access).
-- Only 'start' counts for the policy's `children`. What's there already can't be told apart: it's 'adopted'.
ALTER TABLE session_parents ADD COLUMN id_source TEXT;
UPDATE session_parents SET id_source = 'adopted' WHERE child_session_id IS NOT NULL;
