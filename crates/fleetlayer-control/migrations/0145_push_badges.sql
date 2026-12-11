-- The app icon's badge follows Needs you (sc-12464). push_badges: the phone's app opens badge updates (it said so when
-- it turned push on), so the control plane sends it one whenever its person's count changes; an older app never asked
-- and never gets one. push_badge_sent: the count its phone was last told, by a badge update or a notification; NULL
-- when unknown, so the next pass sends it.
ALTER TABLE devices ADD COLUMN push_badges INTEGER NOT NULL DEFAULT 0;
ALTER TABLE devices ADD COLUMN push_badge_sent INTEGER;
