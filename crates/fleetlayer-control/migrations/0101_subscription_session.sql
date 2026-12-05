-- The session that made a subscription, as `<session id>@<node>` (sc-9581 step 1): its events go to that session
-- under the name it goes by now while it runs, so a rename keeps them; otherwise to the tab, as before.
ALTER TABLE subscriptions ADD COLUMN session TEXT;
