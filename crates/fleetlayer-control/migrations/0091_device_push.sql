-- Push notifications to a person's phone (sc-9545): the relay the phone registered with, the handle it gave this plane
-- (which can do nothing but send that one phone pushes sealed to it, and which the phone can revoke), and the phone's
-- age post-quantum recipient that pushes are sealed to. All three or none.
ALTER TABLE devices ADD COLUMN push_relay TEXT;
ALTER TABLE devices ADD COLUMN push_handle TEXT;
ALTER TABLE devices ADD COLUMN push_recipient TEXT;
