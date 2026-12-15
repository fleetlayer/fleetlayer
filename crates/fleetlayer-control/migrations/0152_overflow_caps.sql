-- The overflow account's daily spending cap (sc-12809, `docs/usage.md`, "A daily cap").
--
-- `overflow_cap_limit`: the cap a person (or an agent with their yes) set, one row per tenant: an amount per rolling
-- 24 hours in the account's currency, or NULL for no cap. With no row, `usage.overflow.daily_cap` in the settings is
-- the cap.
CREATE TABLE overflow_cap_limit (
    tenant TEXT PRIMARY KEY,
    amount REAL,
    set_by TEXT NOT NULL,
    set_at INTEGER NOT NULL
);

-- One row per harness while a cap episode lasts. `state` is `capped` (past the cap: no session may use the overflow
-- account, and `approval` asks the person whether to allow another cap's worth today), `carry_on` (they said yes:
-- `allowance` is how much more than the cap it may spend before it closes again) or `unread` (it's in use but its
-- spending hasn't been read lately, so it's closed until it is). The row goes once the last 24 hours' spending is back
-- under the cap, and the allowance with it.
CREATE TABLE overflow_caps (
    tenant TEXT NOT NULL,
    harness TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('capped', 'carry_on', 'unread')),
    approval TEXT,
    allowance REAL NOT NULL DEFAULT 0,
    since INTEGER NOT NULL,
    PRIMARY KEY (tenant, harness)
);
