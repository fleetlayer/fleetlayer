-- Settings that, once on, stay on (sc-10981): taken from control.yaml the first time, then from here, so editing the
-- file and restarting can't turn them off. `chain_approvals`: only a decision signed by a device on the deciding
-- person's chain approves a request (`crate::chain_approvals`).
CREATE TABLE fixed_settings (
    name TEXT NOT NULL PRIMARY KEY,
    since INTEGER NOT NULL
);
