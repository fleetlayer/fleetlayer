- **Main takes changes only through a merge queue** (sc-10730; Nathan, 7 Dec 2026). Direct pushes broke main three
  times in a day, each stalling every deploy that follows main. A pull request now joins a queue that tests it on
  top of the changes ahead of it and squashes it into one commit; CI's `required` job and Lint's `lint` must pass,
  and nobody can push to main, the repository's owner included. Unreleased changelog entries are one file per change
  in `docs/changelog.d/`, so queued pull requests don't conflict; the changelog page reads as before. For
  contributors: [CONTRIBUTING.md](https://github.com/fleetlayer/fleetlayer/blob/main/CONTRIBUTING.md).
