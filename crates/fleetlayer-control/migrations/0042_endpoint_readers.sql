-- Every sender that signs its deliveries (GitHub, Sentry, CircleCI) signs with a secret shared with the endpoint: one
-- column for it, whatever the sender. Kept in clear because verifying an HMAC needs it; it can do no more than forge a
-- delivery to its own endpoint. NULL: no signature check.
ALTER TABLE endpoints RENAME COLUMN github_secret TO signing_secret;
-- The endpoint's own settings (endpoint_config.rs), as JSON: its reader, filters and templates. NULL: none.
ALTER TABLE endpoints ADD COLUMN config TEXT;
