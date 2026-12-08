- **Nodes can ask the plane for key log proofs.** `link/key_proof` answers, for each root or policy version a node
  asks about, its inclusion proof in the latest checkpoint the node's quorum of witnesses cosigned (or the latest the
  log signed), with a consistency proof from the tree the node saw. Root versions, which are public, are proven at
  `POST /v1/key-log/root-proof` too, without a token. Nodes checking them come in a later release.
- **An admin vouches for the key log's key.** `fleetlayer plane root key-log` signs the plane's key transparency log
  key as an admin device (`init` and `recover` do it too); the plane serves the bindings at
  `/.well-known/fleetlayer-key-log`. A binding counts only while its signer is an admin of the root.
- **Witnesses cosign new records within seconds.** The plane asks its key log's witnesses to cosign a moment after
  each record it logs, not only once a minute.
