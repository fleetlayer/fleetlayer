-- A start is its session's, not its tab's (sc-8109): another session starting in a tab of the same name no longer
-- replaces the start of the session that had it. A tab may hold several sessions' starts; each session keeps one.
DROP INDEX session_parents_child;
CREATE INDEX session_parents_tab ON session_parents (tenant, child_node, child_tab);
