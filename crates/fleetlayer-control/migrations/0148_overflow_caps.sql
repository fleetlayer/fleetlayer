-- The overflow account's spending cap while the person is away (sc-12809, `usage.overflow.away_cap`): one row per
-- harness while a cap episode lasts. `state` is `capped` (no session may use the overflow account; `approval` asks the
-- person whether to carry on) or `carry_on` (they said yes: no new cap until they're back at their desk). The row goes
-- when they're back.
CREATE TABLE overflow_caps (
    tenant TEXT NOT NULL,
    harness TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('capped', 'carry_on')),
    approval TEXT NOT NULL,
    since INTEGER NOT NULL,
    PRIMARY KEY (tenant, harness)
);
