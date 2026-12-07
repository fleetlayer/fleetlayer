# Changelog fragments

One small file per change, so two changes never edit the same lines of [the changelog](../changelog.md). Add yours
here instead of writing under the changelog's Unreleased heading:

- Name it `<YYYY-MM-DD>-<slug>.md`: today's date, then a few lowercase words with hyphens
  (`2026-12-07-leases-exclude.md`).
- Write the entries as they'll read in the changelog: one or more `- **What changed.** …` bullets, continuation lines
  indented by two spaces. No headings.

The site shows every fragment under Unreleased, newest date first. A release folds them into `docs/changelog.md` under
its own heading and deletes them (`scripts/changelog release <tag>`). `scripts/changelog check` (part of
`scripts/lint`) checks the files; `scripts/changelog show` prints the changelog as the site shows it.

A step people must take when they upgrade still goes straight into the changelog's "Upgrading from an older release"
section.
