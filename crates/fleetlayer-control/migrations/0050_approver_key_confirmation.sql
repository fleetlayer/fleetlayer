-- A new approver key is activated only once both halves are done: its person's passkey and "These match" on the
-- sign-in page (`matched_at`), and, when they already have an active key, that key's signed yes (`vouched_by`). Their
-- first key decides nothing until `usable_at`, ten minutes after it's activated, which leaves time to remove one an
-- agent slipped past them.
ALTER TABLE approver_keys ADD COLUMN matched_at INTEGER;
ALTER TABLE approver_keys ADD COLUMN vouched_by TEXT;
ALTER TABLE approver_keys ADD COLUMN usable_at INTEGER;
