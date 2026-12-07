- **A branch's subscribers hear when its pull request conflicts with the default branch, or sits green outside the
  merge queue.** GitHub sends no webhook for either. A node whose sessions follow a branch or pull request now holds
  one subscription of its own to the repository's pushes, asks GitHub once per push to the default branch with the
  machine's `gh` sign-in, and tells them `github.pull_request.blocked` (reason `CONFLICTING`, or `NOT_QUEUED` after
  five minutes). Without `gh` signed in the check is off, and the node's health says so.
