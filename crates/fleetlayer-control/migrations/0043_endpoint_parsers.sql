-- The node whose agents may change an endpoint's settings and attach a parser to it (with `write` on
-- endpoint:<label> in the access policy). NULL: only the person, with fleetlayer-control.
ALTER TABLE endpoints ADD COLUMN owner TEXT;
-- An agent-written parser's record (endpoint_config.rs `parser`): deliveries it read, those it dropped (printed
-- nothing), those it failed on (the generic reader stood in), the last error and when, when it last printed an event,
-- and since when the endpoint has had it. For `fleetlayer endpoints` and /healthz.
ALTER TABLE endpoints ADD COLUMN parser_runs INTEGER NOT NULL DEFAULT 0;
ALTER TABLE endpoints ADD COLUMN parser_drops INTEGER NOT NULL DEFAULT 0;
ALTER TABLE endpoints ADD COLUMN parser_errors INTEGER NOT NULL DEFAULT 0;
ALTER TABLE endpoints ADD COLUMN parser_last_error TEXT;
ALTER TABLE endpoints ADD COLUMN parser_last_error_at INTEGER;
ALTER TABLE endpoints ADD COLUMN parser_last_kept_at INTEGER;
ALTER TABLE endpoints ADD COLUMN parser_since INTEGER;
