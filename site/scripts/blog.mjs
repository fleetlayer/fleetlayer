// The blog's rules, in one place for the build (scripts/sync-docs.mjs), the Astro pages (src/pages/blog/) and the
// tests (scripts/blog.test.mjs). Behaviour copied from VisualCI's blog (Apache-2.0, same authors).
//
// src/content/blog/<slug>.md is the post at /blog/<slug>/, with its Markdown copy at /blog/<slug>.md, and the files in
// src/content/blog/<slug>/ (its images) served at /blog/<slug>/<file>. /blog/ lists the posts, newest first, and
// /blog/feed.xml is their Atom feed.
//
// Front matter: title, description, date (YYYY-MM-DD) and author, all required; `image`, a PNG or JPG in the post's
// folder for its link preview; `draft: true` keeps a post out of the build unless FLEETLAYER_BLOG_DRAFTS=1 (the dev
// server and previews). A published post with a `[TODO` placeholder left in it fails the build.
// With no published posts there's no /blog/, no feed and no footer link, so the site never links an empty blog.
import { readdir, readFile, stat } from "node:fs/promises";
import { basename, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parse as parseYaml } from "yaml";
import { site, docsBase } from "../site.config.mjs";

// From scripts/ when this file runs as itself (sync-docs, tests); from the site's folder, where Astro runs, when it's
// bundled into the pages (import.meta.url is then a chunk under dist/).
const here = dirname(fileURLToPath(import.meta.url));
export const blogDir = basename(here) === "scripts" ? resolve(here, "../src/content/blog") : resolve("src/content/blog");
// Read at run time: Vite would replace a plain `process.env.X` in the bundled pages when it builds them.
export const includeDrafts = globalThis["process"]?.env?.["FLEETLAYER_BLOG_DRAFTS"] === "1";

const SLUG = /^[a-z0-9]+(?:-[a-z0-9]+)*$/;
/** Names under /blog/ that can't be posts. */
const RESERVED = new Set(["feed", "index"]);
/** A link that's neither absolute, nor to the site's root, nor an anchor: a file in the post's folder. */
const RELATIVE = /^(?![a-z][a-z0-9+.-]*:|\/|#)/i;

async function exists(path) {
  try {
    await stat(path);
    return true;
  } catch {
    return false;
  }
}

const isoDate = (d) => (d instanceof Date ? d.toISOString().slice(0, 10) : String(d ?? ""));

/**
 * Checks one post's front matter and body and returns the post, or throws with what to fix. `files` is the set of
 * file names in the post's folder (for its image).
 */
export function checkPost(slug, source, files = new Set()) {
  const file = `src/content/blog/${slug}.md`;
  if (!SLUG.test(slug)) throw new Error(`${file}: a post's file name is its address, in lowercase words and hyphens`);
  if (RESERVED.has(slug)) throw new Error(`${file}: /blog/${slug} is taken`);
  const match = source.match(/^---\r?\n([\s\S]*?)\r?\n---\r?\n?([\s\S]*)$/);
  if (!match) throw new Error(`${file} has no front matter`);
  let meta;
  try {
    meta = parseYaml(match[1]) ?? {};
  } catch (e) {
    throw new Error(`${file}: its front matter isn't valid YAML: ${e.message}`);
  }
  for (const key of ["title", "description", "date", "author"]) {
    if (!meta[key]) throw new Error(`${file} has no ${key}`);
  }
  const date = isoDate(meta.date);
  if (!/^\d{4}-\d{2}-\d{2}$/.test(date) || Number.isNaN(Date.parse(`${date}T00:00:00Z`))) {
    throw new Error(`${file}: date must be YYYY-MM-DD, not ${meta.date}`);
  }
  if (meta.draft !== undefined && typeof meta.draft !== "boolean") throw new Error(`${file}: draft is true or false`);
  if (meta.image) {
    if (!/\.(png|jpe?g)$/i.test(meta.image)) throw new Error(`${file}: image must be a PNG or JPG`);
    if (!files.has(meta.image)) throw new Error(`${file}: image ${meta.image} isn't in src/content/blog/${slug}/`);
  }
  const post = {
    slug,
    title: String(meta.title),
    description: String(meta.description),
    date,
    author: String(meta.author),
    image: meta.image ?? null,
    draft: meta.draft === true,
    body: match[2].trim(),
  };
  // A post waiting on a fact (`[TODO ...]`) stays a draft: it never reaches the site with the placeholder in it.
  if (!post.draft && [post.title, post.description, post.body].some((t) => t.includes("[TODO"))) {
    throw new Error(`${file} still has a [TODO]: fill it in or keep the post a draft`);
  }
  return post;
}

/** The posts that ship (with the drafts when `drafts`), newest first. Throws on a broken post, so it never ships. */
export async function loadPosts({ drafts = includeDrafts, dir = blogDir } = {}) {
  if (!(await exists(dir))) return [];
  const posts = [];
  for (const entry of await readdir(dir, { withFileTypes: true })) {
    if (!entry.isFile() || !entry.name.endsWith(".md")) continue;
    const slug = entry.name.slice(0, -".md".length);
    const folder = join(dir, slug);
    const files = (await exists(folder)) ? new Set(await readdir(folder)) : new Set();
    const post = checkPost(slug, await readFile(join(dir, entry.name), "utf8"), files);
    if (!post.draft || drafts) posts.push(post);
  }
  return posts.sort((a, b) => b.date.localeCompare(a.date) || a.slug.localeCompare(b.slug));
}

export const postPath = (post) => `/blog/${post.slug}/`;
export const postMarkdown = (post) => `/blog/${post.slug}.md`;
export const postImage = (post) => (post.image ? `${site.url}/blog/${post.slug}/${post.image}` : null);
export const feedPath = "/blog/feed.xml";

/** A relative link in a post (`shot.png`, `img/shot.png`) is a file in its folder: its address on the site. */
export const fileUrl = (slug, target) => (RELATIVE.test(target) ? `/blog/${slug}/${target.replace(/^\.\//, "")}` : target);

/**
 * The Markdown plugin (for Astro's Sätteri processor, astro.config.mjs) that gives the post pages the same addresses:
 * every relative image and link in a blog post points at /blog/<slug>/<file>, where scripts/sync-docs.mjs copies the
 * post's folder. Other Markdown (the docs) is left alone.
 */
export function blogFilesPlugin(ctx) {
  const m = (ctx.fileURL?.pathname ?? "").match(/\/src\/content\/blog\/([^/]+)\.md$/);
  if (!m) return null;
  const rewrite = (node, c) => {
    const url = node.url && fileUrl(m[1], node.url);
    if (url && url !== node.url) c.setProperty(node, "url", url);
  };
  return { name: "fleetlayer-blog-files", image: rewrite, link: rewrite, definition: rewrite };
}

/** The post as Markdown for agents: absolute links, and pages on this site by their .md copies. */
export function markdownCopy(post) {
  const siteRe = site.url.replace(/[.]/g, "\\.");
  const body = post.body
    .replace(/(\]\()([^)\s]+)/g, (_, open, target) => `${open}${fileUrl(post.slug, target)}`)
    .replace(/(\]\()\/(?!\/)/g, `$1${site.url}/`)
    .replace(new RegExp(`${siteRe}/((?:${docsBase}|blog)/[a-z0-9/_-]+?)/(?=[#)\\s"'>\\]]|$)`, "g"), `${site.url}/$1.md`)
    .replace(new RegExp(`${siteRe}/(${docsBase}|blog)/(?=[#)\\s"'>\\]]|$)`, "g"), `${site.url}/$1.md`)
    .replace(new RegExp(`${siteRe}/(?=[#)\\s"'>\\]]|$)`, "g"), `${site.url}/index.md`);
  const draft = post.draft ? " · Draft" : "";
  return `# ${post.title}\n\n${formatDate(post.date)} · ${post.author}${draft}\n\n${body}\n`;
}

/** The blog's index as Markdown: every post, newest first. */
export function indexMarkdown(posts) {
  return [
    "# Fleetlayer blog",
    `Notes from the people building Fleetlayer. Atom feed: ${site.url}${feedPath}`,
    posts.map((p) => `- [${p.title}](${site.url}${postMarkdown(p)}) (${p.date}, ${p.author}): ${p.description}`).join("\n"),
  ].join("\n\n") + "\n";
}

/** "3 December 2026", from YYYY-MM-DD. */
export function formatDate(date) {
  return new Date(`${date}T00:00:00Z`).toLocaleDateString("en-GB", { day: "numeric", month: "long", year: "numeric", timeZone: "UTC" });
}

const escapeXml = (s) => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");

/** The Atom feed, with each post's full HTML and absolute addresses (feed readers resolve nothing). */
export function atomFeed(posts, htmlBySlug) {
  const absolute = (html) => html.replace(/(href|src)="\/(?!\/)/g, `$1="${site.url}/`);
  const entries = posts.map(
    (p) => `  <entry>
    <title>${escapeXml(p.title)}</title>
    <link rel="alternate" type="text/html" href="${site.url}${postPath(p)}"/>
    <id>${site.url}${postPath(p)}</id>
    <published>${p.date}T00:00:00Z</published>
    <updated>${p.date}T00:00:00Z</updated>
    <author><name>${escapeXml(p.author)}</name></author>
    <summary>${escapeXml(p.description)}</summary>
    <content type="html">${escapeXml(absolute(htmlBySlug.get(p.slug) ?? ""))}</content>
  </entry>`,
  );
  return `<?xml version="1.0" encoding="utf-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <title>Fleetlayer blog</title>
  <subtitle>Notes from the people building Fleetlayer.</subtitle>
  <link rel="self" type="application/atom+xml" href="${site.url}${feedPath}"/>
  <link rel="alternate" type="text/html" href="${site.url}/blog/"/>
  <id>${site.url}/blog/</id>
  <updated>${posts[0].date}T00:00:00Z</updated>
${entries.join("\n")}
</feed>
`;
}
