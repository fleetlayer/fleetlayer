- **A node's self-update replaces every binary a release ships.** `fleetlayer-mail`, `fleetlayer-plane-signer` and
  `fleetlayer-cells` were left out, so they stayed at the version first installed; `install.sh` left out
  `fleetlayer-cells`. A test now checks that the node's list matches the release workflows' and the installer's.
