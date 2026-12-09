## A moving image tag that goes backwards, or points at an image that failed its checks

- **What it is:** a workflow that pushes an image as `:<commit>` and `:main` in its build step publishes `:main` before
  its smoke test, scan and signing, so an image that fails them is already what deployers pull. And a workflow that
  tags `:main` at the end can still move it backwards: a re-run of an old run, or two pushes finishing out of order. The
  obvious guard, "tag only when this commit is main's head", is wrong for a workflow with `paths:` filters: a later
  commit that touches none of its paths starts no run, so `:main` stays behind until the image's own files change.
- **How it was solved:** sc-11790. Each image workflow pushes `:<commit>` only, and moves `:main` last, with
  `docker buildx imagetools create`, after its checks, and only when `scripts/ci/still-newest` says so. That script
  checks two things: the commit is on `origin/main`, and no later commit on main touches the workflow's own
  `on.push.paths` (read with yq and handed to git as `:(glob)` pathspecs, which read `**` as GitHub does). A later
  commit that does touch them has its own run, which moves the tag. A skipped tag says why in the run's summary. The
  checkout needs `fetch-depth: 0`. Gotcha: if that later run fails its checks, `:main` stays at the image before both.
- **Where it lives now:** `scripts/ci/still-newest`, used by `.github/workflows/{push,demo,relay}.yml`. The guide:
  publishing images your deployers follow by tag.
