- **A pull request the merge queue merges says so.** Its `dequeued` event used to read "PR #12 dequeued", which
  looked like the queue had refused it; it now reads "left the merge queue, merged" (or "left the merge queue" when a
  person took it out). A drop is still `github.pull_request.blocked`, with GitHub's reason, which every subscriber
  hears whatever its `--skip-bots`.
