-- The names an audit row's subject and target went by when they were recorded by session ID (sc-9581 step 1): the
-- row itself keeps `<session id>@<node>`, which the tree commits to and never changes; the names, for reading the log,
-- live here, outside the tree, so they can be left out (or removed) where names are sealed.
CREATE TABLE audit_labels (
    seq INTEGER PRIMARY KEY,
    subject TEXT,
    target TEXT
);
