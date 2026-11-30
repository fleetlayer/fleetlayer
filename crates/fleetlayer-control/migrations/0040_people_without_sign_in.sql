-- People who never sign in (`fleetlayer-control person add`): a test rig's or an automation's person, acted as only
-- through a device token an admin issues. 1 for everyone else.
ALTER TABLE people ADD COLUMN sign_in INTEGER NOT NULL DEFAULT 1;
