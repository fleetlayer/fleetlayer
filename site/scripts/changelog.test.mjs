// The changelog's fragments (docs/changelog.d/): their rules, their order, and folding them into a release. Run with
// `npm test`.
import { test } from "node:test";
import assert from "node:assert/strict";
import { fragmentProblems, sortFragments, stitch, fold, strayEntries, releaseDate, stitchedChangelog } from "./changelog.mjs";

const source = ["# Changelog", "", "Intro.", "", "## Unreleased", "", "## v0.1.0 (1 January 2026)", "", "- **First.** It works.", ""].join("\n");
const a = { name: "2026-02-01-apples.md", text: "- **Apples.** Red ones,\n  and green.\n" };
const b = { name: "2026-02-03-pears.md", text: "- **Pears.** Ripe.\n- **Plums.** Too.\n\n" };
const c = { name: "2026-02-03-berries.md", text: "- **Berries.** Small.\n" };

test("a fragment needs a dated name and holds only entries", () => {
  assert.deepEqual(fragmentProblems(a.name, a.text), []);
  assert.deepEqual(fragmentProblems(b.name, b.text), []);
  assert.match(fragmentProblems("apples.md", a.text)[0], /name it <YYYY-MM-DD>-<slug>\.md/);
  assert.match(fragmentProblems("2026-02-01-Apples.md", a.text)[0], /name it/);
  assert.match(fragmentProblems("2026-02-31-apples.md", a.text)[0], /isn't a date/);
  assert.match(fragmentProblems(a.name, "  \n")[0], /empty/);
  assert.match(fragmentProblems(a.name, "Apples are red.\n")[0], /start with an entry/);
  assert.match(fragmentProblems(a.name, "- **Apples.**\n\n## v9.9.9\n")[0], /:3: only "- " entries/);
  // A fenced block inside an entry may hold anything.
  assert.deepEqual(fragmentProblems(a.name, "- **Apples.** Run:\n\n  ```\n## not a heading\n  ```\n"), []);
});

test("the newest date comes first, and a day's fragments go by name", () => {
  assert.deepEqual(sortFragments([a, b, c]).map((f) => f.name), [c.name, b.name, a.name]);
});

test("stitching puts the entries under Unreleased and leaves the releases alone", () => {
  const out = stitch(source, [a, b, c]);
  assert.equal(
    out,
    [
      "# Changelog", "", "Intro.", "", "## Unreleased", "",
      "- **Berries.** Small.", "- **Pears.** Ripe.", "- **Plums.** Too.", "- **Apples.** Red ones,", "  and green.", "",
      "## v0.1.0 (1 January 2026)", "", "- **First.** It works.", "",
    ].join("\n"),
  );
  assert.equal(stitch(source, []), source);
});

test("an entry written straight into changelog.md is refused", () => {
  const edited = source.replace("## Unreleased\n", "## Unreleased\n\n- **Stray.** Here.\n");
  assert.deepEqual(strayEntries(edited), ["- **Stray.** Here."]);
  assert.throws(() => stitch(edited, [a]), /must stay empty.*Stray/);
  assert.throws(() => stitch("# Changelog\n", [a]), /no "## Unreleased" heading/);
});

test("a release takes the entries under its own heading and leaves Unreleased empty", () => {
  const out = fold(source, [a, c], "v0.2.0", new Date("2026-02-07T23:30:00Z"));
  assert.equal(
    out,
    [
      "# Changelog", "", "Intro.", "", "## Unreleased", "",
      "## v0.2.0 (7 February 2026)", "", "- **Berries.** Small.", "- **Apples.** Red ones,", "  and green.", "",
      "## v0.1.0 (1 January 2026)", "", "- **First.** It works.", "",
    ].join("\n"),
  );
  assert.deepEqual(strayEntries(out), []);
  assert.throws(() => fold(source, [], "v0.2.0", new Date()), /nothing to release/);
  assert.throws(() => fold(source, [a], "0.2.0", new Date()), /isn't a release tag/);
  assert.throws(() => fold(source, [a], "v0.1.0", new Date()), /already has a section/);
  assert.equal(releaseDate(new Date("2026-12-01T00:00:00Z")), "1 December 2026");
});

test("the repo's own changelog and fragments stitch", async () => {
  const out = await stitchedChangelog();
  assert.match(out, /^# Changelog\n/);
  assert.match(out, /\n## Unreleased\n\n(- \*\*|## v)/);
});
