-- The pin a peer's link last agreed through the contract handshake (docs/compatibility.md), as JSON
-- (`fleetlayer_protocol::contract::Pin`): its version with when it was first agreed, and its protections. Enforced
-- only once it has held for a day, as the node's link pin is, so a peer rolled back soon after an upgrade still links
-- (sc-10369). NULL with `link_contract` set is a pin from before this: that version, long settled.
ALTER TABLE peers ADD COLUMN link_pin TEXT;
