## Finishing a fleet key setup that stopped partway

- **What it is:** `fleetlayer plane root init` on a hosted control plane sends the signer's recovery key with the setup code,
  then makes the fleet key. A run that stops midway leaves a seed under `pending-kits/`, and plane-root.md mentions it only
  once: a reader doesn't know to run the command again (it finishes with the same key), or what to do with the file
  afterwards.
- **How it was solved:** running `init` again picks the pending kit up (sc-10763, sc-10765).
- **Where it lives now:** `fleetlayer plane root init` in the CLI, docs/plane-root.md. Should become a short
  troubleshooting section in plane-root.md: what the file is, that it holds key material, and when it's removed.
