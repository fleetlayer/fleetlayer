-- Needs you history (sc-11953): what each person answered, decided, ticked done or dismissed, kept for good so it's
-- never hidden. On a plane that seals (sealed_summaries or sealed_names) the question and the answer aren't kept here:
-- `sealed` is 1 and title, asked, answer and answer_text are NULL.
CREATE TABLE todo_done (
    tenant TEXT NOT NULL,
    id TEXT NOT NULL,
    person TEXT NOT NULL,
    kind TEXT NOT NULL,
    item TEXT NOT NULL,
    node TEXT,
    session_id TEXT,
    session_name TEXT,
    title TEXT,
    asked TEXT,
    answer TEXT,
    answer_text TEXT,
    sealed INTEGER NOT NULL DEFAULT 0,
    via TEXT NOT NULL,
    asked_at INTEGER,
    done_at INTEGER NOT NULL,
    PRIMARY KEY (tenant, id)
);
CREATE INDEX todo_done_person ON todo_done (tenant, person, done_at);

-- A follow-up's key, once delivered: a retry with the same key isn't sent twice.
CREATE TABLE todo_done_followups (
    tenant TEXT NOT NULL,
    person TEXT NOT NULL,
    done_id TEXT NOT NULL,
    key TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (tenant, person, done_id, key)
);
