-- Subjects whose events reached no subscriber (sc-9602, unheard.rs): one row per channel and subject ('' for events
-- without one), its counts covering the last day. `open_kind` and `open_fallback` are the kind of trouble last seen
-- there and where it went, until an event of that kind that isn't trouble clears it: that all-clear follows it to the
-- fleet's trouble fallback. A subscription that covers a subject removes its row; rows a week old are pruned.
CREATE TABLE unheard (
    tenant TEXT NOT NULL,
    channel TEXT NOT NULL,
    subject TEXT NOT NULL,
    events INTEGER NOT NULL,
    troubles INTEGER NOT NULL,
    last_kind TEXT NOT NULL,
    fallback TEXT,
    open_kind TEXT,
    open_fallback TEXT,
    first_at INTEGER NOT NULL,
    last_at INTEGER NOT NULL,
    PRIMARY KEY (tenant, channel, subject)
);
CREATE INDEX unheard_last_at ON unheard (last_at);
