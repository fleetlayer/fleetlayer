-- Token totals (`claude.tokens`) published before 4c186805 over-counted: a transcript too big to read in one round
-- counted its old history as new, and v0.4.25 looked transcripts up by the rotator's session names. Each node's
-- plugin starts its totals afresh with the fix, and the next rounds rebuild the history; the history from before is
-- dropped once, so rates and costs on the Usage page aren't skewed by it for a day.
DELETE FROM reading_history WHERE kind = 'claude.tokens';
