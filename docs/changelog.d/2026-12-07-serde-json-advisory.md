- **serde_json 1.0.157** (security, RUSTSEC-2026-0649: a `RawValue` read from a `Map` skipped JSON validation). Fleetlayer
  never reads a `RawValue` that way, so nothing was exposed; the bump clears the advisory check.
