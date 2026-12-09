-- The key log's rebuild asks, for each of version 1's rows, whether the audit log names it already: without this
-- index each ask read the whole audit log.
CREATE INDEX IF NOT EXISTS audit_log_by_verb_target ON audit_log (verb, target);
