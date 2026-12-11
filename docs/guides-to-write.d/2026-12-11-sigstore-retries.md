## Keyless signing fails whenever Sigstore's public log does

- **What it is:** on 11 Dec 2026 Rekor answered 500 "unexpected result from transparency log" for most of the day (a
  storage limit in its database), so every `cosign sign` and `attest-build-provenance` on main failed and nothing
  deployed. Reads and verification kept working, and a retry sometimes got through.
- **How it was solved:** each `cosign sign` gets five tries with a growing wait, and each `attest-build-provenance`
  step one more try a minute later (`continue-on-error`, then a repeat step that runs only on failure).
- **Where it lives now:** `.github/workflows/` (images, main-build, push, relay, demo, release).
