- **A CircleCI workflow held for an approval ends its commit subscription as "nothing failed"** (sc-11901). CircleCI
  sends no event while a workflow waits on an approval job, so a pipeline that stops at a hold before a deploy left
  `fleetlayer subscribe ci --commit` to time out with "still pending" and a `gh api` check that doesn't apply. Now, when
  only CircleCI's workflows are left and nothing failed, the ending says nothing failed and that the workflow is most
  likely on hold for an approval.
