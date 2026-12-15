-- Sessions parked on the overflow account it isn't open to (sc-13039, `overflow_park.rs`): kept in `usage_pauses` like a
-- tiered pause, so their node holds their messages the same way, but carried on by their own rule. NULL: a tier's pause.
ALTER TABLE usage_pauses ADD COLUMN reason TEXT;
