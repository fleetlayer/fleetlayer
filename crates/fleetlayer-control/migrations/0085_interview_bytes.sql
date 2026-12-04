-- How much text a guest has sent its interview, in bytes: an interview ends past a cap, so its context stays bounded.
ALTER TABLE peers ADD COLUMN interview_bytes INTEGER NOT NULL DEFAULT 0;
