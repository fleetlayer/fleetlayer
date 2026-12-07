## Hearing when GitHub's merge queue drops a pull request

- **What it is:** with auto-merge and a merge queue, a pull request that conflicts with one merged ahead of it is
  dequeued with no queue run and its auto-merge switched off, so it never comes back by itself, and no CI result
  says so. A plain `dequeued` webhook looks the same as the one a merge brings.
- **How it was solved:** GitHub's `pull_request` webhook carries a `reason` on `dequeued` and `auto_merge_disabled`.
  Fleetlayer's github reader turns a dequeue for anything but a merge, and an auto-merge switched off on an open pull
  request, into `github.pull_request.blocked`, which every subscriber to the branch hears.
- **Footguns:** the queue's bot does the dropping, so a "skip bots" filter would hide it; the two deliveries arrive a
  second apart and are folded into one. A pull request that falls into a conflict with main while waiting outside the
  queue, or sits green with auto-merge on but unqueued, gets no webhook at all: the node asks with one GraphQL query
  per push to the default branch (`mergeable`, `autoMergeRequest`, `isInMergeQueue`, `statusCheckRollup`), using the
  machine's `gh`. `mergeable` is UNKNOWN right after a push while GitHub works it out, so one look five minutes later
  settles it. GraphQL needs a token even for a public repository.
- **Where it lives now:** `crates/fleetlayer-control/src/hooks_blocked.rs`, `crates/fleetlayer-node/src/pr_check.rs`, `docs/events.md`. The guide: CI results
  and merge queues.
