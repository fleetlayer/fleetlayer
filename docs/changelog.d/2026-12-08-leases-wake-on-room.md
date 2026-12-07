- **A pool wakes its next box after a minute when every machine that's up refuses for room.** A member that's up but
  whose admission says no (a laptop that's strained) used to make the pool's next box that's down wait the whole
  `overflow_after`, though no slot was about to free. Now, once every member that's up has refused for room for a
  minute and a request has waited a minute, the lowest member that's down gets its `lease.queue`. Members full of
  holders keep the `overflow_after` wait, and tiers still wake one at a time.
- **`up_when_node_back` marks a paused box's kind up when its node comes back.** A box another agent resumed without
  `fleetlayer lease kind up` stayed down in leases, idle, while builds queued for it. A kind that names the box's node
  in `up_when_node_back` is marked up once that node, offline since the mark, is online again (`lease.kind_up`, by
  `leases (up_when_node_back)`).
