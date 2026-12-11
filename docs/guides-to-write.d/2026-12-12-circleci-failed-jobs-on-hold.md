## A CircleCI workflow with failed jobs can sit at an approval job and look like it's waiting to pass

**What it is:** a CircleCI workflow keeps running after some of its jobs fail when other jobs don't depend on them, and
it can reach a hold or approval job that way. CircleCI then sends no `workflow-completed` webhook, possibly for hours.
Anything that judges a commit only by its workflows' results sees "pending, nothing failed", and an agent may ask a
person to approve a deploy of a red commit.

**How it was solved:** Fleetlayer reads CircleCI's `job-completed` webhooks too. A failed job reaches the commit's
subscribers at once, naming the job and its workflow. A commit whose waiting ends with failed jobs in a workflow that
hasn't reported is called failing, with the jobs named, in the deadline message and in the summary. The CircleCI
webhook needs both events ticked (**Workflow completed** and **Job completed**). With the first alone, job failures in a
held workflow reach nobody.

**Where it lives now:** `crates/fleetlayer-control/src/db/commits.rs` (`failed_jobs_of_pending`), the deadline pass in
`hooks.rs`, `commit_summary.rs`; the CI results guide's CircleCI section and the fleetlayer-events skill. It belongs in
the CI results guide's CircleCI setup steps.
