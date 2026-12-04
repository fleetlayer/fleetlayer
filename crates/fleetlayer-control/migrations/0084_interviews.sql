-- Guest interviews (sc-9183, step 3): a door's interview settings, each guest's interviewer session, and its notes.
ALTER TABLE peer_doors ADD COLUMN interviewer_model TEXT;
ALTER TABLE peer_doors ADD COLUMN interviewer_effort TEXT;
ALTER TABLE peer_doors ADD COLUMN interviewer_prompt TEXT;
-- The guest's interviewer: its node (one of the door's pool), the Claude session ID once the node reports it, and
-- where its session is: starting, running, failed (never started), closing, closed.
ALTER TABLE peers ADD COLUMN interview_node TEXT;
ALTER TABLE peers ADD COLUMN interview_session TEXT;
ALTER TABLE peers ADD COLUMN interview_state TEXT;
ALTER TABLE peers ADD COLUMN interview_tries INTEGER NOT NULL DEFAULT 0;
ALTER TABLE peers ADD COLUMN interview_next INTEGER;
-- Notes the interviewer writes about its guest: written from the guest's input, never edited, at most 50 a guest.
CREATE TABLE peer_notes (
    id INTEGER PRIMARY KEY,
    tenant TEXT NOT NULL,
    peer TEXT NOT NULL,
    plane TEXT NOT NULL,
    at INTEGER NOT NULL,
    node TEXT NOT NULL,
    session TEXT NOT NULL,
    text TEXT NOT NULL,
    msgs_in INTEGER NOT NULL,
    msgs_out INTEGER NOT NULL
);
CREATE INDEX peer_notes_plane ON peer_notes (plane, at);
-- Guests now talk only to their interviewer: agents opened to a door's guests are closed.
DELETE FROM peer_opened WHERE level LIKE 'guests:%';
