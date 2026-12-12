## A CircleCI workflow waiting at its approval job sends no webhook, so a green build sits unnoticed

**What it is:** CircleCI sends `workflow-completed` only when a workflow ends, and nothing when it reaches an approval
(hold) job. A pipeline that ends in an approval before its deploy stays silent once every job is green. An agent that
waits for CI hears nothing until its own timeout, and a deploy queue's turn can expire unused.

**How it was solved:** CircleCI also reports every job to GitHub as a commit status, and an approval job as `pending`
with "Your job is on hold on CircleCI!". Fleetlayer keeps each status's description. When a job is on hold and every
other CircleCI job of the commit has passed, with nothing failed and no other run going, the commit's subscribers hear
"green and waiting at an approval job", and their subscriptions end. Gotchas: GitHub's webhook needs the **Statuses**
event. A pipeline may patch the hold's status to success so the pull request's checks read green. A job counts as on
hold until a status says it was approved, whatever its state shows.

**Where it lives now:** `crates/fleetlayer-control/src/hooks_holds.rs`, `db::commit_statuses`; the CI results guide's
CircleCI section and the fleetlayer-events skill. It belongs in the CI results guide.
