- **A device key opens on a slower machine than the one that sealed it.** The command line sealed device keys with a
  scrypt work factor timed on the machine, and refused to open one far above what the opening machine would choose, so
  a key sealed on a fast Mac could be refused on a Raspberry Pi or a busy box, reported as a wrong passphrase. Keys are
  now sealed at a fixed 2^18 everywhere, every machine opens up to at least 2^21 (which covers keys sealed before), and
  a key that needs more work than that says so instead of blaming the passphrase.
