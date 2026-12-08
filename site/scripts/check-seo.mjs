// Fails the build when a page of the built site is missing what search engines and link previews read (sc-9703):
// one <title>, unique across the site; a meta description, unique too; one canonical link, its own address, listed
// in the sitemap; one <h1>; the page's language; og:title, og:description and og:image. And the sitemap lists every
// page, robots.txt allows crawling and names the sitemap, and no page says noindex. A private page (site.config.mjs's
// privatePages) is the other way round: it must say noindex and stay out of the sitemap. A title over 70 characters or a
// description outside 50 to 170 gets cut or padded in search results: those only warn.
import { readFile, readdir } from "node:fs/promises";
import { join, resolve, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { site, privatePages } from "../site.config.mjs";

const dist = resolve(dirname(fileURLToPath(import.meta.url)), "../dist");
const base = site.url.replace(/\/$/, "");

async function walk(dir) {
  const out = [];
  for (const e of await readdir(dir, { withFileTypes: true })) {
    const p = join(dir, e.name);
    if (e.isDirectory()) out.push(...(await walk(p)));
    else if (e.name.endsWith(".html")) out.push(p);
  }
  return out;
}

const decode = (s) =>
  s.replace(/&amp;/g, "&").replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/&lt;/g, "<").replace(/&gt;/g, ">");
const all = (re, s) => [...s.matchAll(re)].map((m) => decode(m[1]).trim());
const meta = (head, attr, name) =>
  all(new RegExp(`<meta[^>]*\\s${attr}="${name}"[^>]*\\scontent="([^"]*)"`, "g"), head).concat(
    all(new RegExp(`<meta[^>]*\\scontent="([^"]*)"[^>]*\\s${attr}="${name}"`, "g"), head),
  );

const sitemap = await readFile(join(dist, "sitemap-0.xml"), "utf8");
const listed = new Set(all(/<loc>([^<]+)<\/loc>/g, sitemap));
const problems = [];
const warnings = [];
const byTitle = new Map();
const byDescription = new Map();
const seen = new Set();

for (const file of await walk(dist)) {
  const rel = "/" + file.slice(dist.length + 1);
  const html = await readFile(file, "utf8");
  if (/<meta[^>]*http-equiv="refresh"/i.test(html)) continue; // a redirect page
  const notFound = rel === "/404.html";
  const path = rel.replace(/index\.html$/, "");
  const url = base + path;
  const head = html.split("</head>")[0];
  const say = (what) => problems.push(`${path}: ${what}`);

  const titles = all(/<title>([\s\S]*?)<\/title>/g, head);
  if (titles.length !== 1 || !titles[0]) say(`has ${titles.length} titles in its head`);
  else {
    if (titles[0].length > 70) warnings.push(`${path}: its title is ${titles[0].length} characters (over 70 gets cut)`);
    if (!notFound) byTitle.set(titles[0], [...(byTitle.get(titles[0]) ?? []), path]);
  }
  const descriptions = meta(head, "name", "description");
  if (descriptions.length !== 1 || !descriptions[0]) say("has no meta description");
  else {
    const n = descriptions[0].length;
    if (n > 170 || n < 50) warnings.push(`${path}: its description is ${n} characters (50 to 170 shows whole)`);
    if (!notFound) byDescription.set(descriptions[0], [...(byDescription.get(descriptions[0]) ?? []), path]);
  }
  const noindex = /<meta[^>]*name="robots"[^>]*content="[^"]*noindex/i.test(head);
  if (privatePages.includes(path)) {
    if (!noindex) say("is private but doesn't say noindex");
    if (listed.has(url)) say("is private but is in the sitemap");
    continue;
  }
  if (noindex && !notFound) say("says noindex");
  if (!/<html[^>]*\slang="[a-z]/.test(html)) say("has no lang on <html>");
  for (const p of ["og:title", "og:description", "og:image"])
    if (meta(head, "property", p).filter(Boolean).length !== 1) say(`has no ${p}`);
  const h1s = (html.match(/<h1[\s>]/g) ?? []).length;
  if (h1s !== 1) say(`has ${h1s} <h1> headings`);
  if (notFound) continue;
  const canonical = all(/<link[^>]*rel="canonical"[^>]*href="([^"]+)"/g, head);
  if (canonical.length !== 1) say(`has ${canonical.length} canonical links`);
  else if (canonical[0] !== url) say(`its canonical link is ${canonical[0]}, not its own address`);
  if (!listed.has(url)) say("isn't in the sitemap");
  seen.add(url);
}

for (const [title, paths] of byTitle) if (paths.length > 1) problems.push(`${paths.join(", ")}: share the title "${title}"`);
for (const [d, paths] of byDescription)
  if (paths.length > 1) problems.push(`${paths.join(", ")}: share the description "${d.slice(0, 60)}…"`);
for (const url of listed) if (!seen.has(url)) problems.push(`the sitemap lists ${url}, which isn't a page`);

const robots = await readFile(join(dist, "robots.txt"), "utf8");
if (/^Disallow:\s*\/\s*$/m.test(robots)) problems.push("robots.txt disallows the whole site");
if (!robots.includes(`Sitemap: ${base}/sitemap-index.xml`)) problems.push("robots.txt doesn't name the sitemap");

for (const w of warnings) console.warn(`check-seo: note: ${w}`);
if (problems.length) {
  for (const p of problems) console.error(`check-seo: ${p}`);
  process.exit(1);
}
console.log(`check-seo: ${seen.size} pages have their titles, descriptions, canonical links and previews, all in the sitemap`);
