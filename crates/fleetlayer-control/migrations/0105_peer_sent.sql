-- The federation ID of each text sent to a peer, by pair and the text's HMAC: a send of the same text within ten
-- minutes of the first takes the same ID, so the other side answers it from its record and never delivers it twice
-- (an ID from the clock's ten-minute window changed for a retry that crossed into the next window).
CREATE TABLE peer_sent (
    plane TEXT NOT NULL,
    pair TEXT NOT NULL,
    hmac TEXT NOT NULL,
    fx TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (plane, pair, hmac)
);
CREATE INDEX peer_sent_by_at ON peer_sent (at);
