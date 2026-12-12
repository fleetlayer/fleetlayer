## Paired your phone from the QR code, and it says "No machine you may start on"

- **What it is:** `fleetlayer up` enrols the computer before anyone has joined. Pairing the phone from its QR code made
  the first person, but before sc-12516 it didn't give them the computers nobody owned. New Session then said "No
  machine you may start on", and the built-in policy refused them every session on their own computer.
- **How it was solved:** pairing from a code (and `fleetlayer phone --token`) now gives the new owner every computer
  with no owner, as signing up through an invite does. A fleet paired before the fix needs one command:
  `fleetlayer admin node owner <computer> <you>`.
- **Where it lives now:** only docs/changelog.d/2026-12-12-pair-owner-owns.md and docs/sso.md. Guide: a line in the
  laptop and your-phone guides' troubleshooting.
