-- Sealed summaries (sc-9494, docs/envelopes.md): with `sealed_summaries`, a summary's text arrives in a sealed envelope
-- the control plane can't open, kept here; its text columns are left empty.
ALTER TABLE summaries ADD COLUMN sealed TEXT;
