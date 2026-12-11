- **A CircleCI job that fails in a workflow still going reaches the commit's subscribers at once** (sc-12555). Such a
  workflow can then wait at an approval job and never report, and the subscription used to end saying "nothing failed,
  most likely on hold". Now the deadline's message and the commit's summary name the failed jobs.
