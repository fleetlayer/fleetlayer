- **A CircleCI workflow that's green and waiting at an approval job says so at once** (sc-12570). CircleCI sends
  nothing while a workflow waits at its approval, so a commit's subscribers heard nothing until their deadline. Now
  CircleCI's commit statuses on GitHub show the hold. Once every other job has passed, the subscribers hear "green and
  waiting at an approval job", with its name, and the subscription ends.
