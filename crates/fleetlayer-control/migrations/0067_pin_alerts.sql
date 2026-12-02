-- A node whose pinned bundle signing key isn't the key its source publishes (sc-8849): one row per bundle and node
-- while it lasts, so the alert goes out once and the all-clear once.
CREATE TABLE pin_alerts (
    tenant TEXT NOT NULL,
    bundle TEXT NOT NULL,
    node TEXT NOT NULL,
    pinned TEXT NOT NULL,
    published TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (tenant, bundle, node)
);
