- **CI lookups no longer slow the control plane down.** A commit's stored CircleCI job results and GitHub commit
  statuses are now read from a new index, so a lookup reads only the last day's events of that kind. Before, each one
  read every event on the `ci` channel and ran on every CircleCI status. The workflow runs heard on a branch and the
  check for a repository's missing deliveries use the same index.
- A CircleCI status for a commit nobody waits on no longer waits for the commits lock. A burst of statuses for one
  commit runs one check for its approval job, not one per status.
- An endpoint handles at most 64 deliveries at once. The next one gets a 503 that says why, so it isn't held in memory
  ([events](events.md)). The log names the refused delivery's ID and event type. An endpoint with a signing secret
  still takes every CI run's own event, pull request and merge group.
