-- The device (`dev_…`) whose token enrolled an approver key, when a device did (sc-9587): removing the device, by hand,
-- by signing out everywhere or after 90 days unused, removes its keys too, so a lost phone or Mac can't go on reading
-- or deciding requests. NULL for keys enrolled before this column, or another way.
ALTER TABLE approver_keys ADD COLUMN device TEXT;
CREATE INDEX approver_keys_device ON approver_keys (tenant, device);
