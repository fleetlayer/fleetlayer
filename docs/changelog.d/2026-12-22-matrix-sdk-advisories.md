- **The Matrix plugin takes matrix-sdk 0.20.1.** It fixes six advisories in 0.20.0's end-to-end encryption
  (RUSTSEC-2026-0699 to 0703 and 0704), among them a room created as encrypted that could send its first messages
  unencrypted. p521, which the HPKE sealing pulls in, goes to 0.14.1 for RUSTSEC-2026-0662.
