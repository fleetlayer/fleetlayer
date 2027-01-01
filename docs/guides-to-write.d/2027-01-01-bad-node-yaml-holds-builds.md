## A typo in node.yaml holds every new build on a self-updating node

**What it is:** a node.yaml line that no build can read (a misspelt or made-up setting). The node updates itself to
a new build, and the new build can't start. The build before can't read the file either, so the node can't tell
whose fault it is. The trial fails, the build is held, and each newer build fails the same way and is held in turn
(about a dozen per node in a week). Fixing the file didn't help: the heartbeat kept saying "will be tried once more
tomorrow", and the only way out was deleting held.json by hand.

**How it was solved (sc-13323):** when no build can read node.yaml, the trial records a hash of the file, and the
hold lasts only until the file changes. Such a failure never counts towards holding a build for good.
`fleetlayer-node retry-updates` clears every hold once you've fixed whatever made a build fail.

**Where it lives now:** `crates/fleetlayer-node/src/update_trial.rs`, and the self-update part of
`docs/guides/node-services.md`.
