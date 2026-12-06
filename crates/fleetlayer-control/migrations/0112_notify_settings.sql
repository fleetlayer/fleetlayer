-- People's notification settings (sc-10142): per person, their defaults (scope '') and per session (`<id>@<node>`):
-- which events notify and on which devices, NULL for "as the defaults say". A session's mute stays in session_marks;
-- Who set each part, `person` or the agent (`<caller>@<node>`): events_by, devices_by, and muted_by for the mute (NULL:
-- the person did). agents_may, on the defaults row only: whether agents may set their notifications for sessions shared
-- with them (NULL: yes). set_by: who changed the row last.
CREATE TABLE notify_settings (
    tenant TEXT NOT NULL,
    person TEXT NOT NULL,
    scope TEXT NOT NULL,
    events TEXT,
    events_by TEXT,
    devices TEXT,
    devices_by TEXT,
    muted_by TEXT,
    agents_may INTEGER,
    set_by TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (tenant, person, scope)
);
-- Sessions' icons, set by rule (sc-10142): scope `session:<id>@<node>`, `folder:<path>@<node>` or
-- `project:<name>@<node>`;
-- icon is JSON ({icon} | {text} | {site} | {picture}, with colour). The most specific rule that matches wins.
CREATE TABLE icon_rules (
    tenant TEXT NOT NULL,
    scope TEXT NOT NULL,
    icon TEXT NOT NULL,
    set_by TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (tenant, scope)
);
