-- Version 1 access rules are gone (sc-9250): every tenant decides with its version 2 policy (policy_files) or the
-- built-in default. acl_rules held the v1 rules; tenant_settings held only the v1 default (acl_default).
DROP TABLE acl_rules;
DROP TABLE tenant_settings;
