-- Each tenant's pages service's public address, as the service says it with its speak token (`base` on
-- /v1/shares/hosted): only ever used to build the links people are told (sc-8293), never fetched. The newest wins.
CREATE TABLE pages_bases (
  tenant TEXT PRIMARY KEY,
  url TEXT NOT NULL,
  at INTEGER NOT NULL
);
