-- A `chat` share is for one session: the page's agent when the share was made. A page whose frontmatter later names
-- another session doesn't carry the share to it.
ALTER TABLE shares ADD COLUMN session TEXT;
