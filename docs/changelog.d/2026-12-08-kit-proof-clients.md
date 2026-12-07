- **Clients check a hosted plane's kit proof themselves (sc-10810).** A plane signer that awaited its owner marks the
  plane's card `"recovery": "kit"`, the control plane keeps the kit proof version 1 came with and serves it with the
  chain (`kit_proof`), and `fleetlayer plane root show`, `init` and the other root commands refuse such a plane's root
  when the proof is missing or doesn't check against the card. Such a plane's ID is an `fk_` one (sc-10929): the kit
  mode is hashed into it, so a card can't drop the mode and keep its ID. IDs of planes set up by hand don't change. Older command lines and peers can't read a card that
  carries the field: update them before reading a hosted plane ([Plane root](plane-root.md)).
