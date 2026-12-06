// Tabs in a doc: the site's sections and bars, and the Markdown copy with every version in full. Run with `npm test`.
import { test } from "node:test";
import assert from "node:assert/strict";
import { hasTabs, tabsForSite, tabsForMarkdown } from "./tabs.mjs";

const doc = [
  "Intro.",
  "",
  "<!-- tabs -->",
  "",
  "## Standard",
  "",
  "### What it is",
  "",
  "For everyone.",
  "",
  "## Technical",
  "",
  "### What it is",
  "",
  "#### The pieces",
  "",
  "For the person setting it up.",
  "",
  "<!-- /tabs -->",
  "",
  "After.",
].join("\n");

test("a doc with a tabs block is noticed, and one without isn't", () => {
  assert.ok(hasTabs(doc));
  assert.ok(!hasTabs("## Standard\n\nNo block."));
});

test("the site gets a section per tab, each with the bar and its own tab marked", () => {
  const html = tabsForSite(doc, "x.md");
  assert.match(html, /^Intro\.\n\n<div class="fl-tabs">/);
  assert.match(html, /<\/div>\n\nAfter\.$/);
  const sections = html.match(/<section [^>]*>/g);
  assert.deepEqual(sections, [
    '<section class="fl-tab" id="standard" data-tab="standard" aria-label="Standard">',
    '<section class="fl-tab" id="technical" data-tab="technical" aria-label="Technical">',
  ]);
  assert.ok(html.includes('<a href="#standard" aria-current="true">Standard</a><a href="#technical">Technical</a>'));
  assert.ok(html.includes('<a href="#standard">Standard</a><a href="#technical" aria-current="true">Technical</a>'));
  // The tab's own heading becomes the bar, so the headings inside move up a level.
  assert.ok(!html.includes("## Standard"));
  assert.ok(html.includes("\n## What it is\n"));
  assert.ok(html.includes("\n### The pieces\n"));
  assert.ok(!html.includes("####"));
  // Blank lines around the Markdown inside the HTML, so it stays Markdown.
  assert.ok(html.includes("</nav>\n\n## What it is"));
  assert.ok(html.includes("For everyone.\n\n</section>"));
});

test("the Markdown copy keeps every version and drops the markers", () => {
  const md = tabsForMarkdown(doc, "x.md");
  assert.ok(!md.includes("<!--"));
  assert.ok(md.includes("## Standard\n\n### What it is\n\nFor everyone."));
  assert.ok(md.includes("## Technical\n\n### What it is\n\n#### The pieces"));
  assert.match(md, /^Intro\.\n\n## Standard/);
  assert.match(md, /setting it up\.\n\nAfter\.$/);
});

test("a malformed block is refused with the file's name", () => {
  const block = (inner) => `<!-- tabs -->\n${inner}\n<!-- /tabs -->`;
  assert.throws(() => tabsForSite(block("Loose text.\n\n## A\n\na\n\n## B\n\nb"), "x.md"), /x\.md: .*start with/);
  assert.throws(() => tabsForSite(block("## Only\n\none"), "x.md"), /at least two/);
  assert.throws(() => tabsForMarkdown(block("## Same\n\na\n\n## same\n\nb"), "x.md"), /same name/);
});
