## Checking Android key attestations against Google's revocation list without failing open

**What it is:** Google publishes revoked attestation keys at `https://android.googleapis.com/attestation/status` (about
1,850 entries and 189 KB in December 2026, served with `Cache-Control: max-age=86400`, revocations "typically within
several days of discovery"). A verifier that fetches it naively fails open: a timeout leaves it with no list and it
skips the check, a stale cache or a mirror serves an older list that un-revokes keys, or a truncated answer replaces a
full one. Google also says expired factory-provisioned keys (older phones) stay trustworthy, which tempts verifiers to
stop checking validity altogether.

**How it was solved:** fetch every 6 hours and at start, with a size cap and a timeout, read strictly, and keep the last
good list on disk. Refuse a list that's empty, published before the kept one (Last-Modified, else Date), or less than
half its size, and keep the old one. Log every key that leaves the list. Alert when no fresh list has come for 30
hours, and after 72 hours confirm nothing Android rather than trust the old list, saying why to the person. Validity
stays checked strictly; Google's exception for old factory keys would be a decision of its own, for that one root.

**Where it lives now:** `crates/fleetlayer-control/src/attestation.rs` (the fetcher and health),
`fleetlayer_plane::attestation::Revocations` (the rules every verifier shares), and "Confirmed phones and Macs" in
`docs/device-chains.md`. The guide: verifying phone attestations on your own server.
