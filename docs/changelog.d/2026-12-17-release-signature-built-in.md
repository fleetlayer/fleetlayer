- **A node checks a release's signature itself, always (sc-13028).** Before it updates itself, a node checks that the
  release's `SHA256SUMS` carries the release workflow's Sigstore signature for that tag. Until now that needed cosign
  installed and `update.verify_signature: true` set, so by default a tampered release could have rolled out to every
  machine. The check is built in now (the Sigstore project's Rust verifier), so cosign isn't needed. It's on by default.
  A release that fails it isn't installed, and the node's heartbeat says why. `update.cosign` is gone, and
  `verify_signature: false` turns the check off ([Only signed releases](releasing.md#only-signed-releases)).
