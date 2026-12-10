## Machines behind one NAT share GitHub's unauthenticated API limit

**What it is:** api.github.com allows 60 unauthenticated requests an hour per public address. Every machine behind
the same NAT shares those 60: a home router, an office, a cloud VPC with one egress address. A fleet's nodes checking for
updates, a deploy script and anything else that reads releases add up quickly. A fleet hit this on 10 Dec 2026. Its
six nodes started together, so they checked at the same second every three hours. Every check got
`403 rate limit exceeded`, and the nodes stayed on a 12-hour-old build. A failed check waited a full interval and
raised nothing.

**How it was solved (sc-12166):** the update check no longer uses the API. GitHub serves everything it needs
elsewhere, outside that limit:
- **The latest release:** the `Location` of `github.com/<repo>/releases/latest`, read without following the
  redirect. Like the API, it leaves out drafts and prereleases.
- **The newest builds:** `releases.atom`. It lists about ten entries, in no reliable order, so sort them by your own
  version data.
- **A release's files:** `releases/download/<tag>/<name>`.
- **Ancestry and commit counts:** a bare clone with `--filter=tree:0`. It has every commit and no files: about 2 MB,
  cloned in a second.

Gotchas:
- Never use `--depth`, which breaks `rev-list --count`.
- A bare clone has no fetch refspec, so fetch `+refs/heads/main:refs/heads/main`.
- `merge-base --is-ancestor` exits 128, not 1, for a commit the clone doesn't have.

Then:
- jitter each machine's check within the interval;
- retry a failed one within minutes, backing off;
- report checks failing for longer than an interval as a health problem.

**Where it lives now:** `crates/fleetlayer-node/src/update_source.rs`, and [Releases and
updates](../releasing.md). DocSpring's own autodeploy did the same.
