// The changelog's Unreleased section, kept as one small file per change in docs/changelog.d/ so that two changes never
// edit the same lines of docs/changelog.md (with a merge queue, every pull request that added to the top of one file
// conflicted with the one merged before it).
//
//   docs/changelog.d/<YYYY-MM-DD>-<slug>.md   one change's entries: "- **What changed.** …" bullets, as they'll read
//   docs/changelog.md                          every release; its "## Unreleased" section stays empty
//
// The site build stitches the fragments into Unreleased (sync-docs.mjs), newest date first. A release folds them into
// docs/changelog.md under its own heading and deletes them. Needs nothing but Node:
//
//   node site/scripts/changelog.mjs check             every fragment is well formed, and Unreleased is empty in changelog.md
//   node site/scripts/changelog.mjs show              the changelog as the site shows it
//   node site/scripts/changelog.mjs release v0.5.0    fold the fragments into a "## v0.5.0 (<today>)" section
//
// scripts/changelog runs it from anywhere in the repo.

import { readFile, writeFile, readdir, rm } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const repoDir = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
export const changelogFile = join(repoDir, "docs/changelog.md");
export const fragmentsDir = join(repoDir, "docs/changelog.d");

const NAME = /^(\d{4}-\d{2}-\d{2})-([a-z0-9]+(?:-[a-z0-9]+)*)\.md$/;
const HEADING = "## Unreleased";
const MONTHS = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

/** What's wrong with one fragment, as a list of sentences (empty when it's fine). */
export function fragmentProblems(name, text) {
  const problems = [];
  const m = name.match(NAME);
  if (!m) {
    problems.push(`${name}: name it <YYYY-MM-DD>-<slug>.md (today's date, then a few lowercase words with hyphens)`);
  } else if (Number.isNaN(Date.parse(m[1])) || new Date(m[1]).toISOString().slice(0, 10) !== m[1]) {
    problems.push(`${name}: ${m[1]} isn't a date`);
  }
  const lines = text.replace(/\s+$/, "").split("\n");
  if (!text.trim()) problems.push(`${name}: it's empty`);
  else if (!lines[0].startsWith("- **")) problems.push(`${name}: start with an entry, "- **What changed.** …"`);
  let inFence = false;
  for (const [i, line] of lines.entries()) {
    if (/^\s*(```|~~~)/.test(line)) inFence = !inFence;
    if (inFence || line === "") continue;
    // Only entries and their indented continuation lines: a heading would become a release of its own.
    if (!line.startsWith("- ") && !/^\s/.test(line)) {
      problems.push(`${name}:${i + 1}: only "- " entries and their indented lines belong in a fragment`);
      break;
    }
  }
  return problems;
}

/** Fragments in the order the changelog lists them: newest date first, then by name. */
export function sortFragments(fragments) {
  return [...fragments].sort((a, b) => {
    const [da, db] = [a.name.slice(0, 10), b.name.slice(0, 10)];
    return da === db ? a.name.localeCompare(b.name) : db.localeCompare(da);
  });
}

/** The fragments' entries as one list. */
export function entries(fragments) {
  return sortFragments(fragments)
    .map((f) => f.text.trim())
    .filter(Boolean)
    .join("\n");
}

// The lines of the Unreleased section: from its heading to the next "## " heading.
function unreleased(source) {
  const lines = source.split("\n");
  const start = lines.indexOf(HEADING);
  if (start < 0) throw new Error(`docs/changelog.md has no "${HEADING}" heading`);
  let end = lines.findIndex((l, i) => i > start && l.startsWith("## "));
  if (end < 0) end = lines.length;
  return { lines, start, end };
}

/** Entries written straight into changelog.md's Unreleased section, which belong in fragments. */
export function strayEntries(source) {
  const { lines, start, end } = unreleased(source);
  return lines.slice(start + 1, end).filter((l) => l.trim() !== "");
}

function withUnreleased(source, body) {
  const { lines, start, end } = unreleased(source);
  return [...lines.slice(0, start + 1), "", ...(body ? [body, ""] : []), ...lines.slice(end)].join("\n");
}

/** The changelog as readers see it: the fragments' entries under Unreleased. */
export function stitch(source, fragments) {
  const stray = strayEntries(source);
  if (stray.length) {
    throw new Error(`docs/changelog.md: "${HEADING}" must stay empty; move this into a file in docs/changelog.d/: ${stray[0].slice(0, 80)}`);
  }
  return withUnreleased(source, entries(fragments));
}

/** "7 December 2026", the way the changelog's release headings write a date. */
export function releaseDate(date) {
  return `${date.getUTCDate()} ${MONTHS[date.getUTCMonth()]} ${date.getUTCFullYear()}`;
}

/** The changelog with the fragments folded into a new release's section, and Unreleased empty above it. */
export function fold(source, fragments, tag, date) {
  if (!/^v\d+\.\d+\.\d+(-[0-9A-Za-z.]+)?$/.test(tag)) throw new Error(`${tag} isn't a release tag (v0.5.0)`);
  if (source.split("\n").some((l) => l.startsWith(`## ${tag} `))) throw new Error(`docs/changelog.md already has a section for ${tag}`);
  const body = entries(fragments);
  if (!body) throw new Error("no fragments in docs/changelog.d/: nothing to release");
  stitch(source, []); // fails on stray entries
  return withUnreleased(source, "").replace(`${HEADING}\n\n`, `${HEADING}\n\n## ${tag} (${releaseDate(date)})\n\n${body}\n\n`);
}

/** Every fragment on disk. README.md explains the folder and isn't one. */
export async function loadFragments(dir = fragmentsDir) {
  const names = (await readdir(dir).catch(() => [])).filter((n) => n !== "README.md").sort();
  return Promise.all(names.map(async (name) => ({ name, text: await readFile(join(dir, name), "utf8") })));
}

/** The stitched changelog, failing on any fragment that isn't well formed. */
export async function stitchedChangelog() {
  const fragments = await loadFragments();
  const problems = fragments.flatMap((f) => fragmentProblems(f.name, f.text));
  if (problems.length) throw new Error(problems.join("\n"));
  return stitch(await readFile(changelogFile, "utf8"), fragments);
}

async function main([command, tag]) {
  if (command === "check") {
    const fragments = await loadFragments();
    await stitchedChangelog();
    console.error(`changelog: ${fragments.length} fragment(s), all well formed`);
  } else if (command === "show") {
    process.stdout.write(await stitchedChangelog());
  } else if (command === "release" && tag) {
    await stitchedChangelog();
    const fragments = await loadFragments();
    await writeFile(changelogFile, fold(await readFile(changelogFile, "utf8"), fragments, tag, new Date()));
    for (const f of fragments) await rm(join(fragmentsDir, f.name));
    console.error(`changelog: folded ${fragments.length} fragment(s) into ${tag} and deleted them; commit docs/`);
  } else {
    console.error("usage: scripts/changelog check | show | release <tag>");
    process.exit(2);
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main(process.argv.slice(2)).catch((err) => {
    console.error(err.message);
    process.exit(1);
  });
}
