- **Device chain links can carry the phone's or Mac's platform attestation.** An `add` or `rotate` link may bring
  `attestation` beside its signatures: Apple App Attest over the link's bytes, or Android Key Attestation of the device
  key. It's outside the signed bytes and never decides whether a link is valid, only whether its device counts as
  confirmed, which each verifier works out from the chain with its own pins and Google's revocation list
  (`fleetlayer_plane::attestation::of_chain`). A control plane drops an attestation whose certificates aren't valid at
  its own clock, so a backdated link can't bring in an expired one, and takes a link's body up to 64 KiB to make room.
  The apps don't attest yet, so no device is confirmed until they do (sc-11235).
