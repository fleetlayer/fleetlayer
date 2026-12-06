-- The peer-link version a peer's link last agreed through the contract handshake (docs/compatibility.md), or NULL when
-- it never did. Once set, this plane refuses a handshake with that peer that comes without a contract, so a man in the
-- middle can't quietly take a link back to the plain handshake (trust on first use, like an SSH host key).
ALTER TABLE peers ADD COLUMN link_contract INTEGER;
