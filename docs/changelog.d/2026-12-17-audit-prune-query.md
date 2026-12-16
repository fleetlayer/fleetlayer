- **The audit log's retention prune reads only the rows it may remove.** The control plane prunes 5 minutes after it
  starts, so on every deploy. Finding where to prune read every row the log keeps, 30 days of them or more, and took 4
  seconds on a busy disk. It now reads from the oldest row kept up to the first one inside the retention: 6 ms instead of
  181 ms on a 3-million-row log (sc-13272).
