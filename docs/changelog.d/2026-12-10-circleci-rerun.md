- **`fleetlayer subscribe ci --commit` waits for a CircleCI rerun or a second pipeline on the same commit (sc-10706).**
  CircleCI sends nothing when a workflow starts, so a subscription settled on the first workflow's result, often a
  cancelled one, and missed the rerun. Now a job's result, even a success that isn't passed on, marks its workflow as
  running when the commit has already reported a workflow of that name, and the commit's subscriptions wait for it. A
  first workflow settles as before, since one held by an approval job can wait for hours.
