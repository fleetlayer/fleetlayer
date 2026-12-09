## Adding a phone to your device chain with a code

- **What it is:** on a control plane whose approvals come only from people's chain devices, a phone approves only once
  it's on its owner's chain. The command line's `fleetlayer plane chain add-device` shows a short code on one side and
  the phone's Join with a code takes it on the other (or the phone adds a device the other way round), and both
  compare it so the control plane can't slip in a key of its own. Nothing walks a person through it end to end.
- **How it was solved:** #183 (sc-10755, sc-11243, sc-11210): the phone joins a chain with a code and signs approvals
  with its chain key. On main, not yet in an App Store build (0.2.0 is live as of 10 Dec 2026).
- **Where it lives now:** `docs/device-chains.md` (Add a device; Approve from a device on your chain) and the phone
  app's chain screens. It should become a section of `docs/guides/phone-app.md` once the build ships, and the
  app-privacy page should then list the chain key and login key the phone keeps.
