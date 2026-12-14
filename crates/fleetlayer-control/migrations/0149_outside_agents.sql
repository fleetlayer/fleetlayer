-- Outside agents (sc-12800): a person's agent with no machine, such as an assistant in another company's app,
-- addressed `<name>@<label>`. The label is the admin's choice. The key is kept only as a SHA-256 hash, found by its
-- public ID, and `kind` says what the key is, so no other route can take it.
CREATE TABLE outside_agents (
    id TEXT PRIMARY KEY,
    tenant TEXT NOT NULL,
    name TEXT NOT NULL,
    name_norm TEXT NOT NULL,
    label TEXT NOT NULL,
    owner TEXT NOT NULL,
    title TEXT NOT NULL,
    key_hash TEXT NOT NULL UNIQUE,
    kind TEXT NOT NULL DEFAULT 'outside' CHECK (kind = 'outside'),
    created_at INTEGER NOT NULL,
    created_by TEXT NOT NULL,
    rotated_at INTEGER
);
CREATE UNIQUE INDEX outside_agents_address ON outside_agents (tenant, name_norm, label);

-- One namespace for what follows the `@` in an address: a machine's name, a machine name the plane once had, a
-- connected fleet's name and an outside agent's label, each lower-cased. Every writer claims its name here, in the
-- same transaction as its change (`names::claim`), so the database refuses a second kind of owner for a name. A
-- retired name may be taken again by a machine, never by an outside agent.
CREATE TABLE name_claims (
    tenant TEXT NOT NULL,
    name_norm TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('node', 'retired', 'peer', 'label')),
    at INTEGER NOT NULL,
    PRIMARY KEY (tenant, name_norm)
);

INSERT OR IGNORE INTO name_claims (tenant, name_norm, kind, at)
    SELECT tenant, lower(name), 'node', created_at FROM nodes;
INSERT OR IGNORE INTO name_claims (tenant, name_norm, kind, at)
    SELECT tenant, lower(name), 'peer', 0 FROM peers WHERE state != 'removed';
-- Machine names the database still remembers, though the machines are gone: retired.
INSERT OR IGNORE INTO name_claims (tenant, name_norm, kind, at)
    SELECT tenant, lower(child_node), 'retired', 0 FROM session_parents WHERE child_node != '';
INSERT OR IGNORE INTO name_claims (tenant, name_norm, kind, at)
    SELECT tenant, lower(node), 'retired', 0 FROM role_watchers WHERE node != '';
INSERT OR IGNORE INTO name_claims (tenant, name_norm, kind, at)
    SELECT tenant, lower(local_node), 'retired', 0 FROM peer_pairs WHERE local_node != '';

-- The claims are kept by the database itself, so no writer can skip them: a machine or a connected fleet can't take an
-- outside agent's label, and an outside agent can't take any other kind of name. The error's text starts
-- `name_claims:`, which `names::refusal` turns into words.
CREATE TRIGGER name_claims_node_added AFTER INSERT ON nodes BEGIN
    SELECT RAISE(ABORT, 'name_claims: an outside agent''s label')
        WHERE EXISTS (SELECT 1 FROM name_claims WHERE tenant = NEW.tenant AND name_norm = lower(NEW.name) AND kind = 'label');
    INSERT INTO name_claims (tenant, name_norm, kind, at) VALUES (NEW.tenant, lower(NEW.name), 'node', NEW.created_at)
        ON CONFLICT (tenant, name_norm) DO UPDATE SET kind = 'node', at = excluded.at WHERE kind = 'retired';
END;

CREATE TRIGGER name_claims_node_removed AFTER DELETE ON nodes BEGIN
    UPDATE name_claims SET kind = 'retired', at = CAST(strftime('%s', 'now') AS INTEGER) * 1000
        WHERE tenant = OLD.tenant AND name_norm = lower(OLD.name) AND kind = 'node'
        AND NOT EXISTS (SELECT 1 FROM nodes WHERE tenant = OLD.tenant AND lower(name) = lower(OLD.name));
END;

CREATE TRIGGER name_claims_peer_added AFTER INSERT ON peers WHEN NEW.state != 'removed' BEGIN
    SELECT RAISE(ABORT, 'name_claims: an outside agent''s label')
        WHERE EXISTS (SELECT 1 FROM name_claims WHERE tenant = NEW.tenant AND name_norm = lower(NEW.name) AND kind = 'label');
    INSERT INTO name_claims (tenant, name_norm, kind, at) VALUES (NEW.tenant, lower(NEW.name), 'peer', NEW.created_at)
        ON CONFLICT (tenant, name_norm) DO UPDATE SET kind = 'peer', at = excluded.at WHERE kind = 'retired';
END;

CREATE TRIGGER name_claims_peer_back AFTER UPDATE OF state ON peers
    WHEN OLD.state = 'removed' AND NEW.state != 'removed' BEGIN
    SELECT RAISE(ABORT, 'name_claims: an outside agent''s label')
        WHERE EXISTS (SELECT 1 FROM name_claims WHERE tenant = NEW.tenant AND name_norm = lower(NEW.name) AND kind = 'label');
    INSERT INTO name_claims (tenant, name_norm, kind, at) VALUES (NEW.tenant, lower(NEW.name), 'peer', 0)
        ON CONFLICT (tenant, name_norm) DO UPDATE SET kind = 'peer' WHERE kind = 'retired';
END;

-- A removed connected fleet frees its name, as before.
CREATE TRIGGER name_claims_peer_removed AFTER UPDATE OF state ON peers
    WHEN OLD.state != 'removed' AND NEW.state = 'removed' BEGIN
    DELETE FROM name_claims WHERE tenant = OLD.tenant AND name_norm = lower(OLD.name) AND kind = 'peer'
        AND NOT EXISTS (SELECT 1 FROM peers WHERE tenant = OLD.tenant AND lower(name) = lower(OLD.name) AND state != 'removed');
END;

CREATE TRIGGER name_claims_peer_deleted AFTER DELETE ON peers WHEN OLD.state != 'removed' BEGIN
    DELETE FROM name_claims WHERE tenant = OLD.tenant AND name_norm = lower(OLD.name) AND kind = 'peer'
        AND NOT EXISTS (SELECT 1 FROM peers WHERE tenant = OLD.tenant AND lower(name) = lower(OLD.name) AND state != 'removed');
END;

CREATE TRIGGER name_claims_label_added AFTER INSERT ON outside_agents BEGIN
    SELECT RAISE(ABORT, 'name_claims: a machine''s name, one it had, or a connected fleet''s')
        WHERE EXISTS (SELECT 1 FROM name_claims WHERE tenant = NEW.tenant AND name_norm = NEW.label AND kind != 'label');
    INSERT OR IGNORE INTO name_claims (tenant, name_norm, kind, at) VALUES (NEW.tenant, NEW.label, 'label', NEW.created_at);
END;

-- A label stays claimed after its last agent goes: rules, approvals and subscriptions may still name kiwi@muse, and a
-- machine called muse would inherit them. Another outside agent may take it again.

CREATE TRIGGER outside_agents_label_fixed BEFORE UPDATE OF label, tenant ON outside_agents BEGIN
    SELECT RAISE(ABORT, 'an outside agent''s label never changes: remove it and add it again');
END;
