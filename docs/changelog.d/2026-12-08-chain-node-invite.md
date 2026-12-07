- **A node joins a person's device chain by invite.** `fleetlayer plane chain invite-node` turns a node's join token
  into an invite with a key only the person's device and the node know; the node sends its card tagged under that
  key, `fleetlayer plane chain add-node` checks the tag and signs the node link, and the node checks that link against
  its invite before it proves it, once. New link methods `link/chain_card` and `link/chain_node_proof` (capability
  `chain-invite`), and new routes `GET /v1/chains/cards/<ID>` and `POST /v1/chains/pending`.
  [Device chains](device-chains.md#a-node-joins-your-chain).
