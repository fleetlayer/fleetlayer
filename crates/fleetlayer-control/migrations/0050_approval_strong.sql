-- A request only a person's own strong confirmation approves: a signed decision from one of their approver keys
-- (Touch ID, Face ID) or their passkey on that very request, never a plain click or a token. Set for calls a tool
-- always asks about (`always_ask:`, a 1Password reveal).
ALTER TABLE approvals ADD COLUMN strong INTEGER NOT NULL DEFAULT 0;
