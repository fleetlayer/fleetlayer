- **The control plane stores device chains.** With `device_chains: true` in control.yaml, it takes signed links at
  `POST /v1/chains` only when they follow the chain it holds, serves chains to any token, and signs a phone, Mac or
  command line in with a key on its person's chain. The device token ends the moment that key is revoked or rotated.
  Off by default while the apps' side is built ([Device chains](device-chains.md#on-the-control-plane)).
