-- A subscription hears a bot's edits of its comments only when it asks (`fleetlayer subscribe --bot-edits`, sc-11698).
ALTER TABLE subscriptions ADD COLUMN bot_edits INTEGER NOT NULL DEFAULT 0;
