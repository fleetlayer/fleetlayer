- **A security policy.** `SECURITY.md` says how to report a vulnerability (GitHub's private reporting, or
  security@fleetlayer.ai), and fleetlayer.ai serves `/.well-known/security.txt`. `scripts/lint securitytxt` fails when
  the file's `Expires` is less than 60 days away.
