- **Nodes take a root or policy version only as the key log's newest.** A node reads every leaf of the key
  transparency log itself (`GET /v1/key-log/leaves`, from the address in its node.yaml) and checks they give the root
  of a checkpoint signed by a key an admin vouched for and, with `key_log:` witnesses in node.yaml (like `audit:`),
  cosigned by its own quorum. It takes a version only when it's logged and no newer one is, and stops trusting one it
  holds once a newer one has been logged for longer than `max_lag`. It reads in the background and answers from its
  last good check for `max_lag`, so a plane that stops answering, or read limits used up, doesn't refuse deliveries at
  once. Findings stay on the node's health until `fleetlayer node key-log ack` (`--reset` reads the log again from the
  start); a tree other than the one it read stops it until then, across restarts, and any other finding until a read
  passes. A node that doesn't trust its control plane takes no new root or policy version until `key_log` lists
  witnesses.
- **The key log hides whose records it holds.** Each leaf names its record by a tag salted with the plane root's ID,
  so its checkpoints and leaves are public (`GET /v1/key-log/checkpoint`, `GET /v1/key-log/leaves`: 600 reads a minute
  per IPv4 address or IPv6 /64, 6,000 per IPv6 /48, with no overall limit). `link/key_proof` and `POST /v1/key-log/root-proof` are gone.
- **Heads from before the key log are logged once.** On start, the control plane gives a leaf to its root's newest
  version and each tenant's newest policy version that have none, named in the audit log as `key_log.backfill`.
  Version 1's leaves are logged again first, and the log takes no new record until that's done.
