// The blog's rules: required fields, drafts kept out, and no [TODO] in a published post. Run with `npm test`.
import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtemp, mkdir, writeFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { checkPost, loadPosts, markdownCopy, fileUrl } from "./blog.mjs";

const post = (front, body = "Hello.") => `---\n${front}\n---\n\n${body}\n`;
const base = "title: A post\ndescription: What it says.\ndate: 2026-12-04\nauthor: Someone";

test("a complete post passes, and its date stays YYYY-MM-DD", () => {
  const p = checkPost("a-post", post(base));
  assert.equal(p.date, "2026-12-04");
  assert.equal(p.draft, false);
});

test("every required field is required", () => {
  for (const key of ["title", "description", "date", "author"]) {
    const front = base.split("\n").filter((l) => !l.startsWith(key)).join("\n");
    assert.throws(() => checkPost("a-post", post(front)), new RegExp(`has no ${key}`));
  }
});

test("a bad date, slug or image is refused", () => {
  assert.throws(() => checkPost("a-post", post(base.replace("2026-12-04", "4 Dec 2026"))), /YYYY-MM-DD/);
  assert.throws(() => checkPost("A_Post", post(base)), /lowercase/);
  assert.throws(() => checkPost("feed", post(base)), /taken/);
  assert.throws(() => checkPost("a-post", post(`${base}\nimage: card.gif`)), /PNG or JPG/);
  assert.throws(() => checkPost("a-post", post(`${base}\nimage: card.png`)), /isn't in/);
  assert.equal(checkPost("a-post", post(`${base}\nimage: card.png`), new Set(["card.png"])).image, "card.png");
});

test("a published post with a [TODO] fails; a draft with one is fine", () => {
  assert.throws(() => checkPost("a-post", post(base, "Price: [TODO check].")), /\[TODO\]/);
  assert.throws(() => checkPost("a-post", post(base.replace("A post", "A post [TODO]"))), /\[TODO\]/);
  assert.equal(checkPost("a-post", post(`${base}\ndraft: true`, "Price: [TODO check].")).draft, true);
});

test("drafts ship only when asked for, and posts come newest first", async () => {
  const dir = await mkdtemp(join(tmpdir(), "blog-test-"));
  try {
    await writeFile(join(dir, "older.md"), post(base.replace("2026-12-04", "2026-11-01")));
    await writeFile(join(dir, "newer.md"), post(base));
    await writeFile(join(dir, "draft.md"), post(`${base}\ndraft: true`, "[TODO]"));
    await mkdir(join(dir, "newer"));
    assert.deepEqual((await loadPosts({ dir, drafts: false })).map((p) => p.slug), ["newer", "older"]);
    assert.deepEqual((await loadPosts({ dir, drafts: true })).map((p) => p.slug), ["draft", "newer", "older"]);
    assert.deepEqual(await loadPosts({ dir: join(dir, "missing") }), []);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test("relative files point at the post's folder; the Markdown copy links .md copies", () => {
  assert.equal(fileUrl("p", "shot.png"), "/blog/p/shot.png");
  assert.equal(fileUrl("p", "./img/shot.png"), "/blog/p/img/shot.png");
  assert.equal(fileUrl("p", "/docs/x/"), "/docs/x/");
  assert.equal(fileUrl("p", "https://example.com/"), "https://example.com/");
  const md = markdownCopy(checkPost("p", post(base, "![a](shot.png) [laptop](/docs/guides/laptop/#x) [home](/) [other](/blog/q/)")));
  assert.match(md, /\(https:\/\/fleetlayer\.ai\/blog\/p\/shot\.png\)/);
  assert.match(md, /\(https:\/\/fleetlayer\.ai\/docs\/guides\/laptop\.md#x\)/);
  assert.match(md, /\(https:\/\/fleetlayer\.ai\/index\.md\)/);
  assert.match(md, /\(https:\/\/fleetlayer\.ai\/blog\/q\.md\)/);
});
