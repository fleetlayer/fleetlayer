- **`subscribe ci --commit` follows a CircleCI setup workflow of any name (sc-13503).** A setup workflow was known only
  by its name (`setup`, `setup-workflow` and the like). One named otherwise, such as cigen's `main`, settled the commit
  15 minutes after its success, before the workflows it continued into had finished. CircleCI makes a continued
  workflow only once the setup has stopped. So a job's result from a workflow made after another workflow of its
  pipeline succeeded and stopped now counts as a continued workflow's, and the commit waits for that workflow's result.
  A workflow made at the same time as the first (a deploy workflow that waits at an approval job) still isn't waited for.
