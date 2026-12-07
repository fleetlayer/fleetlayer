-- End page shares left open by a removal that took only part of them (sc-10890): a `chat` or `write` share of a page
-- with no live `read` share beside it (same tenant, person, page and sharer), which `fleetlayer-control shares remove`
-- left behind, and every share to or by a person since removed from the tenant. Since sc-10890 neither opens anything
-- at a decision; this closes them in the record too, so lists and the audit say what holds.
UPDATE shares SET ended_at = CAST(strftime('%s', 'now') AS INTEGER) * 1000, ended_by = 'migration: read share ended'
WHERE ended_at IS NULL AND verb IN ('chat', 'write') AND target LIKE 'page:%'
  AND NOT EXISTS (
    SELECT 1 FROM shares r
    WHERE r.tenant = shares.tenant AND r.person = shares.person AND r.target = shares.target AND r.by = shares.by
      AND r.verb = 'read' AND r.ended_at IS NULL
      AND (r.until IS NULL OR r.until > CAST(strftime('%s', 'now') AS INTEGER) * 1000)
  );

UPDATE shares SET ended_at = CAST(strftime('%s', 'now') AS INTEGER) * 1000, ended_by = 'migration: member removed'
WHERE ended_at IS NULL
  AND EXISTS (
    SELECT 1 FROM members m
    WHERE m.tenant = shares.tenant AND (m.person = shares.person OR m.person = shares.by) AND m.removed_at IS NOT NULL
  );
