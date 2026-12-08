## Stale merge-queue runs that hold runners for hours

- **What it is:** when a group in GitHub's merge queue fails, or a pull request leaves the queue, the queue builds the
  groups behind it again on new refs (`gh-readonly-queue/main/pr-<n>-<sha>`). Nothing cancels the old groups' runs:
  `concurrency: ${{ github.ref }}` never matches, because each build has its own ref. With many agents queueing at
  once, the stale runs pile up and use up the account's concurrent jobs, and the queue stalls. On 8 Dec 2026,
  thirteen of them held hosted runners for up to two hours.
- **How it was solved:** a concurrency group keyed on the pull request can't be written: Actions expressions have no
  way to strip the sha from the ref. So a small workflow runs on `merge_group` and on `pull_request: types:
  [dequeued]`. It reads the queue's entries over GraphQL (`mergeQueue(branch:) { entries { headCommit { oid } } }`)
  and cancels every merge-group run, queued or running, whose head sha isn't an entry's head commit. Lowering the
  ruleset's `max_entries_to_build` (to 3 here) keeps the number of groups building at once, multiplied by the
  workflows per group, under the job limit.
- **Footguns:**
  - The script must stop when the queue can't be read, or it cancels every merge-group run (`set -e`; a null
    `mergeQueue` fails the `jq`).
  - A fork's pull request gets a read-only token, so skip the dequeue run for forks.
  - Give the workflow a concurrency group with `cancel-in-progress`, so only the newest view of the queue acts.
- **Where it lives now:** `.github/workflows/queue-cancel.yml`. The guide: CI results and merge queues.
