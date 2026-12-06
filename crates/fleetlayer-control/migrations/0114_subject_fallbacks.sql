-- A channel's fallback for some of its subjects only (sc-10217): `pattern` is a subject, a whole repository
-- (`owner/repo`) or a prefix (`visualcihq/*`), matched as subscriptions match them. It comes before the channel's own
-- fallback and the fleet's trouble fallback, so a repository's failures reach the session that owns it.
CREATE TABLE subject_fallbacks (
  tenant TEXT NOT NULL,
  channel TEXT NOT NULL,
  pattern TEXT NOT NULL,
  target TEXT NOT NULL,
  PRIMARY KEY (tenant, channel, pattern)
);
