- **A pull request the merge queue drops, or whose auto-merge is switched off, is `github.pull_request.blocked`.**
  Neither fails a check, so a branch's subscribers heard only a `dequeued` that looked like the one a merge brings, and
  a pull request that conflicted with one merged ahead of it sat outside the queue with its auto-merge off. The event
  carries GitHub's reason and says what to do, reaches every subscription to the branch or the pull request whatever
  its `--failures`, `--actions` or `--skip-bots`, and the dequeue and the auto-merge switching off arrive as one message.
