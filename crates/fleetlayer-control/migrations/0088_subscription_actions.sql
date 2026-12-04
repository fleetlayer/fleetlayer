-- More filters on a subscription (sc-9351): only events with these GitHub actions (a JSON array; [] is every action),
-- none by a bot, and none by these GitHub logins (a JSON array). CI results aren't affected by any of them.
ALTER TABLE subscriptions ADD COLUMN actions TEXT NOT NULL DEFAULT '[]';
ALTER TABLE subscriptions ADD COLUMN skip_bots INTEGER NOT NULL DEFAULT 0;
ALTER TABLE subscriptions ADD COLUMN skip_authors TEXT NOT NULL DEFAULT '[]';
