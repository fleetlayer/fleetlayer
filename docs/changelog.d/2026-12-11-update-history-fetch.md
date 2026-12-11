- **Nodes keep updating after main moves on** (sc-12166 follow-up). The update check's copy of main's history (a
  clone without files) was brought up to date by fetching GitHub's address rather than the clone's own remote, so git
  expected every folder the new commits reach and stopped with "did not send all necessary objects" at every check
  once main had moved on: nodes stayed on the build they had. It now fetches through the clone's remote with the same
  filter, which also mends a clone the old fetch left broken, and a clone that still can't be brought up to date is
  cloned again (about 2 MB). Errors name git's command ("git fetch: …", not "git -c: …").
