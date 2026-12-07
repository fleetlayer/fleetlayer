- **A plane's root and its signer share one recovery kit** (security). On a plane its owner's app set up (a hosted
  cell), version 1 of the root is taken only with a kit proof: both recovery keys sign version 1 together, and the
  control plane checks them against the plane's card and the version. Before, a root could name a recovery key from
  another kit (the command line always drew a fresh one), leaving the plane with two recovery keys. `fleetlayer plane
  root init` sends the proof; the phone app must send it too before it can make a root on such a plane.
