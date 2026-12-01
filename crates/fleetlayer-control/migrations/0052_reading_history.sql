-- The history of usage readings (`*.usage`, and plan changes from `*.signin_age`), for burn rates and forecasts
-- (`GET /v1/usage/trend`). `readings` keeps only the newest; this keeps one row per kind, key and source node every five
-- minutes (sooner when a figure changes), thinned to one an hour after 14 days and deleted after 400.
CREATE TABLE reading_history (
    tenant TEXT NOT NULL DEFAULT 'default',
    kind TEXT NOT NULL,
    key TEXT NOT NULL,
    node TEXT NOT NULL,
    at INTEGER NOT NULL,
    data TEXT NOT NULL,
    PRIMARY KEY (tenant, kind, key, node, at)
);
CREATE INDEX reading_history_at ON reading_history (tenant, kind, at);

-- Whether the fleet's usage forecast says it runs dry before the next reset, so `usage.forecast` goes out once per
-- episode and `usage.ok` when it recovers, across restarts.
CREATE TABLE usage_alerts (
    tenant TEXT PRIMARY KEY,
    since INTEGER NOT NULL
);
