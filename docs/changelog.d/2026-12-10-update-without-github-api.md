- **Nodes update themselves without GitHub's API.** The update check asked api.github.com, whose unauthenticated
  limit is 60 requests an hour per address, shared by everything behind the same NAT. A fleet's nodes, all checking
  at the same second, ran into it and stayed on a day-old build, with nothing to say so. The check now reads:
  - the latest release from where github.com's `releases/latest` page redirects;
  - main builds from the releases feed;
  - each release's files from their download links;
  - main's history from a small clone it keeps, when git is installed (only without git does it still ask GitHub's
    compare).

  Each node checks at its own random moment in the interval, retries a failed check within minutes, and reports a
  problem in its heartbeat once checks have failed for a whole interval.
