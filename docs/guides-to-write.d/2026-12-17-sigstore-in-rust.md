## Checking a keyless Sigstore signature in a Rust program, without cosign

- **What it is:** a self-updating program that shells out to `cosign verify-blob` makes every user install cosign, so
  the check ends up optional and off. The Sigstore project's Rust crates (`sigstore-verify`, `sigstore-trust-root`)
  check a bundle in process. Three things to know:
  - Its policy checks the certificate's identity (the workflow at its ref) and issuer, but not the GitHub run claims
    that cosign's `--certificate-github-workflow-*` flags check. Read those from the same certificate yourself: Fulcio's
    extensions 1.3.6.1.4.1.57264.1.12 (repository URL), .14 (ref) and .20 (trigger), each a DER UTF8String.
  - The trusted root rotates. Fetch it over TUF (cached on disk) and fall back to the copy the crate embeds, so a
    rotation never strands an older install, and a network blip only means a possibly stale root.
  - Keep a real published bundle and its signed file as test fixtures: they check the whole path, Rekor proof
    included, offline.
- **How it was solved:** Fleetlayer's node checks each release this way before updating (sc-13028).
- **Where it lives now:** `crates/fleetlayer-node/src/release_sig.rs`, docs/releasing.md ("Only signed releases").
