- **`fleetlayer subscribe ci --commit` waits for a CircleCI rerun or a second pipeline on the same commit (sc-10706).**
  CircleCI sends nothing when a workflow starts, so a subscription settled on the first workflow's result, often a
  cancelled one, and missed the rerun. Now a job's result, even a success that isn't passed on, marks its workflow as
  running, and the commit's subscriptions wait for that workflow's result.
