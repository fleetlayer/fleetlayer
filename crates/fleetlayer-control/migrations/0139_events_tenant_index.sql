-- The newest events of a tenant (`GET /v1/events` without a cursor: the dashboard's Overview and Events pages, on every
-- refresh), its newest ID and the cursor feed. With only `events_channel` (tenant, channel, id), SQLite searched it for
-- the tenant and then sorted every one of the tenant's events to take the newest: 0.3 s on a copy of a production
-- database with 377,000 events on a fast disk, 1-3 s on the server's own, holding a pooled connection throughout, so
-- a dashboard's burst of requests left the rest waiting seconds for one (sc-10629). With this index it's under 1 ms.
CREATE INDEX events_tenant ON events (tenant, id);
