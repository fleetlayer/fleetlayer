-- Rules for single sessions come from the tenant's signed policy now (sc-9495): their own signatures go.
DROP TABLE session_rules;
DELETE FROM plane_flags WHERE name LIKE 'session_rules_in_force%';
