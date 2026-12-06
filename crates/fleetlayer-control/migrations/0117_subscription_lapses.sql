-- Subscriptions an agent made under its own grant that stopped being allowed (sc-10305): one row per agent and channel
-- while it lasts, so the agent and the admins are told once when it stops, and once when it applies again.
CREATE TABLE subscription_lapses (
    tenant TEXT NOT NULL,
    target TEXT NOT NULL,
    channel TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (tenant, channel, target)
);
