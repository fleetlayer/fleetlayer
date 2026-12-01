-- A read token can be scoped (sc-7961): to a person (`owner`, as approve tokens have), reading only what that person
-- may read, and to channels (`channels`: a JSON list of channel patterns; NULL: every channel).
ALTER TABLE api_tokens ADD COLUMN channels TEXT;
