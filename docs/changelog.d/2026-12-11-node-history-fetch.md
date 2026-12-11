- **Nodes on main stopped updating once main moved on; now they keep going.** A node's copy of main's history (used to check a build comes
  after the one it runs) was fetched by its address rather than as the clone's own remote, and on some versions of git
  every fetch failed ("did not send all necessary objects"), so the node never updated again. It now fetches from the
  clone's remote, and makes a fresh copy when a fetch fails.
