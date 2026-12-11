- **A session-long lease's start message says how long it lasts** (sc-12445). It read "has started (until  at the
  latest)" with no time, and the `lease_acquire` tool said "until ? at the latest": both now say the lease lasts while
  the session works. A reason that ends in a full stop no longer gets a second one.
