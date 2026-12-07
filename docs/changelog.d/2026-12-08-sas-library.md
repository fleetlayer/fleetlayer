- **Short codes for enrolling devices.** `fleetlayer_plane::sas` is Matrix's `m.sas.v1` (X25519 with HKDF-SHA256, the
  key commitment, decimal and emoji codes, `hkdf-hmac-sha256.v2` MACs), checked bit for bit against vodozemac, with
  shared vectors for the phone and Mac apps in `crates/fleetlayer-plane/tests/fixtures/sas-vectors.json`.
