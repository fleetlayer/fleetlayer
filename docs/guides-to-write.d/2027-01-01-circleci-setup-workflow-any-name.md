## A CircleCI setup workflow not named "setup" settles a commit before its tests finish

**What it is:** a CircleCI project with dynamic config (cigen generates one) whose setup workflow has an ordinary name,
such as `main`. Its success arrives first, and CircleCI's webhooks don't say that more workflows are coming. A
subscriber that waits a quiet spell and then settles reports "passed: main" while the continued workflow
(`test_build_deploy`) still has jobs to run, and that workflow's result never reaches anyone.

**How it was solved (sc-13503):** the continued workflows share the setup's pipeline, and CircleCI makes them only once
the setup has stopped. Every job result carries its workflow's `created_at` and its pipeline's ID, and every workflow
result carries `stopped_at`. So a job from a workflow made after another workflow of the same pipeline succeeded and
stopped is a continued workflow's, and the commit waits for that workflow's result. A workflow made at the same time
as the first isn't waited for, since it may sit at an approval job for hours. Gotchas: it needs the webhook's **Job
completed** event, and the continued workflow's first job must finish within the 15 minutes the commit settles in.
Naming the setup workflow `setup` still works without either.

**Where it lives now:** `crates/fleetlayer-control/src/hooks_circleci.rs`, and the CircleCI section of
`docs/guides/ci-results.md`.
