-- A guest being declined (sc-9183, step 3): state 'declining' with why, the parting words, and the step it's at
-- (0 the parting message, 1 the link, 2 the interview's end, then removed), so a crash midway carries on.
ALTER TABLE peers ADD COLUMN decline_reason TEXT;
ALTER TABLE peers ADD COLUMN decline_message TEXT;
ALTER TABLE peers ADD COLUMN decline_step INTEGER NOT NULL DEFAULT 0;
-- Why an interview couldn't end on its node yet (a stalled node shows in /healthz and the guests list).
ALTER TABLE peers ADD COLUMN interview_problem TEXT;
-- An ended interview's transcript (JSONL, its last 4 MiB when longer), read only by admins on the control plane's host.
CREATE TABLE peer_transcripts (
    id INTEGER PRIMARY KEY,
    tenant TEXT NOT NULL,
    peer TEXT NOT NULL,
    plane TEXT NOT NULL,
    node TEXT NOT NULL,
    session TEXT,
    at INTEGER NOT NULL,
    size INTEGER NOT NULL,
    cut INTEGER NOT NULL,
    data BLOB NOT NULL
);
CREATE INDEX peer_transcripts_peer ON peer_transcripts (tenant, peer);
