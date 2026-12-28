// The App Store's and Google Play's pictures of the phone app: each approved app screen in the site's phone frame,
// under the headline and line the site's screenshots page gives it (visualci.yml, `gallery:`), so the listings, the
// site and the screenshots page say the same thing in the same type.
//
//   node scripts/screenshots/store-posters.mjs [shots] [out dir]
//
// `shots` is a folder holding the app's screenshots (`ios/<screen>-light.png`, `android/<screen>-light.png`, as the
// screenshot suites name them), or nothing for the approved ones on main from VisualCI's public gallery.
//
// - iPhone: 1206 x 2622, the size App Store Connect asks for (6.3").
// - Android: 1080 x 1920, inside Google Play's 9:16 rule.
// - Google Play's feature graphic: 1024 x 500, the phone page's promise beside Android's Needs you.
//
// Light only, as a public listing shows one theme. Each picture is drawn at 2x with the site's own fonts (web/fonts),
// checked loaded, and scaled down in the browser. Writes <out>/store/{ios,android}-<screen>.png and
// android-feature.png. PLAYWRIGHT_MODULE and CHROMIUM_PATH as take.mjs.
import { existsSync, mkdirSync, readFileSync } from "node:fs";

const root = new URL("../../", import.meta.url);
const shots = process.argv[2] && process.argv[2] !== "-" ? process.argv[2] : null;
const out = `${process.argv[3] ?? "screenshots"}/store`;
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? "playwright");
mkdirSync(out, { recursive: true });

const fail = (why) => {
  console.error(`store-posters: ${why}`);
  process.exit(1);
};

// The screens each listing shows, in order: the ones the site's phone page and screenshots page show.
const SCREENS = {
  ios: ["sessions", "needs-you", "conversation", "approval", "usage", "machines"],
  android: ["sessions", "needs-you", "conversation-scrolled", "approval", "usage"],
};
// Shown whole, smaller, so the row of buttons at the bottom shows: the request is the point, and so is answering it.
const WHOLE = new Set(["approval"]);
// Where the poster's bottom edge may cut a phone that runs off it, at the latest, as a share of the screenshot's
// height: above the tab bar (it starts at about 90% on both phones), never across it.
const CUT = 0.87;
const SIZE = { ios: { width: 1206, height: 2622 }, android: { width: 1080, height: 1920 } };
const FEATURE = { width: 1024, height: 500 };
// The phone page's promise (site/src/pages/phone.astro), for the feature graphic.
const PROMISE = "Check in on your agents from your phone";

// Each shot's headline and line, as visualci.yml's gallery gives them to the screenshots page.
function gallery() {
  const text = readFileSync(new URL("visualci.yml", root), "utf8");
  const words = new Map();
  for (const m of text.matchAll(/^ {4}"([^"]+)":\n {6}title: "([^"]+)"\n {6}description: "([^"]+)"/gm)) {
    words.set(m[1], { title: m[2], description: m[3] });
  }
  return words;
}
const WORDS = gallery();

async function shot(name) {
  if (shots) {
    const file = `${shots}/${name}.png`;
    if (!existsSync(file)) fail(`no ${file}`);
    return readFileSync(file);
  }
  // A shot visualci.yml's gallery just gained is published by the next build of its suite on main: wait for it up to
  // STORE_POSTERS_WAIT seconds (CI, on the push that adds it), checking each minute.
  const until = Date.now() + Number(process.env.STORE_POSTERS_WAIT ?? 0) * 1000;
  for (;;) {
    const r = await fetch(`https://app.visualci.com/g/docspring/fleetlayer/${name}.png`);
    if (r.ok) return Buffer.from(await r.arrayBuffer());
    if (r.status !== 404 || Date.now() >= until) fail(`the gallery has no approved ${name} (${r.status})`);
    console.error(`store-posters: ${name} isn't in the gallery yet; trying again in a minute`);
    await new Promise((done) => setTimeout(done, 60_000));
  }
}

// The pages are served from one made-up origin, so the fonts load as from any site.
const ORIGIN = "https://store-posters.invalid";
const FONTS = { inter: "Inter", "space-grotesk": "Space Grotesk" };
const CSS = `
  @font-face { font-family: "Inter"; font-weight: 100 900; src: url("${ORIGIN}/fonts/inter.woff2") format("woff2"); }
  @font-face { font-family: "Space Grotesk"; font-weight: 300 700; src: url("${ORIGIN}/fonts/space-grotesk.woff2") format("woff2"); }
  /* The site's tokens (site/src/styles/tokens.css), light. */
  :root {
    --paper: oklch(98.5% 0.004 250); --ink: oklch(24% 0.02 258); --ink-2: oklch(34% 0.018 257);
    --accent: oklch(55% 0.2 256); --wash: oklch(94% 0.03 256); --bezel: oklch(12% 0 0);
  }
  * { box-sizing: border-box; margin: 0; padding: 0; }
  body { font-family: "Inter"; color: var(--ink); background: var(--paper); -webkit-font-smoothing: antialiased;
    overflow: hidden; position: relative; }
  /* One light source, behind the phone: a low-chroma wash of the accent, as on the phone page. */
  .glow { position: absolute; z-index: 0; border-radius: 50%; background: var(--wash); filter: blur(60px); }
  h1 { font-family: "Space Grotesk"; font-weight: 600; letter-spacing: -0.02em; line-height: 1.08; text-wrap: balance; }
  p { color: var(--ink-2); line-height: 1.45; text-wrap: pretty; }
  .brand { display: flex; align-items: center; font-family: "Space Grotesk"; font-weight: 500; }
  .brand img { display: block; }
  /* The phone, as on the site's phone page: a thin black bezel and a hairline titanium edge. */
  .handset { position: absolute; z-index: 1; border-radius: 16% / 7.4%; background: var(--bezel);
    box-shadow: 0 0 0 1.5px oklch(62% 0.01 255), 0 0 0 2.5px oklch(30% 0.01 255), 0 40px 70px -24px oklch(15% 0.05 260 / 0.45); }
  .handset .screen { border-radius: 13% / 6%; overflow: hidden; background: var(--paper); }
  .handset img { display: block; width: 100%; }
  /* Android's status bar, which its screenshots leave out (iOS's have 9:41): 24dp of a 411dp-wide screen, on the
     colour of the screen's top edge. */
  .status { display: flex; align-items: center; justify-content: space-between; aspect-ratio: 411 / 24;
    padding: 0 5.84%; color: var(--ink); font-weight: 500; line-height: 1; }
  /* Android's screens have smaller corners than the iPhone's (about a Pixel's), so the outer tab labels and the status
     bar clear them: the screen's corner is 6% of its width (the screen is about 2.28 times as tall as wide). */
  .handset.android { border-radius: 8% / 3.6%; }
  .handset.android .screen { border-radius: 6% / 2.65%; }
  .status svg { display: block; height: 100%; }`;

// The status bar's icons, on a 24-unit-high box: signal, wifi and battery.
const STATUS_ICONS = `<svg viewBox="0 0 66 24" aria-hidden="true" fill="currentColor">
  <path d="M2 17h3v2H2zM7 14h3v5H7zM12 11h3v8h-3zM17 8h3v11h-3z"/>
  <path d="M33 19l-4.2-5a6.5 6.5 0 0 1 8.4 0z"/><path d="M26.4 11.2a10 10 0 0 1 13.2 0l-1.5 1.8a7.6 7.6 0 0 0-10.2 0z" opacity=".95"/>
  <rect x="46" y="8" width="16" height="10" rx="2.2" fill="none" stroke="currentColor" stroke-width="1.6"/>
  <rect x="48" y="10" width="10" height="6" rx="1"/><rect x="62.6" y="11" width="1.8" height="4" rx=".9"/></svg>`;

const mark = `${ORIGIN}/mark.svg`;
const img = (png) => `data:image/png;base64,${png.toString("base64")}`;

// The phone's screen: the screenshot, under a status bar on Android.
function screen(platform, png, w) {
  const status = platform === "android"
    ? `<div class="status" style="font-size:${w * 0.033}px"><span>9:41</span>${STATUS_ICONS}</div>`
    : "";
  return `<div class="screen">${status}<img src="${img(png)}" alt=""></div>`;
}

// A portrait poster, in CSS pixels at half its size (drawn at 4x, then scaled to its size: 2x). The store shows the
// app's icon and name beside it, so the headline has the top to itself.
function poster(platform, screenName, words, png) {
  const { width, height } = SIZE[platform];
  const w = width / 2;
  const h = height / 2;
  // The words, then the phone below them, running off the bottom edge (on the taller iPhone poster it can be wider),
  // or shown whole, fitted above the bottom edge (data-fit, in picture()).
  const whole = WHOLE.has(screenName);
  const phone = platform === "ios" ? 0.8 : 0.64;
  return `<!doctype html><html><head><meta charset="utf-8"><style>${CSS}
    body { width: ${w}px; height: ${h}px; display: flex; flex-direction: column; align-items: center;
      padding: ${h * 0.06}px ${w * 0.09}px 0; }
    .glow { width: ${w * 1.1}px; height: ${w * 1.1}px; left: ${-w * 0.05}px; top: ${h * 0.4}px; }
    .words { position: relative; z-index: 2; align-self: stretch; display: grid; gap: ${w * 0.04}px; }
    h1 { font-size: ${w * 0.104}px; }
    p { font-size: ${w * 0.048}px; }
    .handset { position: relative; flex: none; width: ${w * phone}px; margin-top: ${w * 0.09}px; padding: ${w * 0.015}px; }
  </style></head><body>
    <div class="glow"></div>
    <div class="words"><h1>${words.title}</h1><p>${words.description}</p></div>
    <figure class="handset ${platform}"${whole ? ` data-fit="${h * 0.035}"` : ` data-cut="${CUT}"`}>${screen(platform, png, w * phone)}</figure>
  </body></html>`;
}

// Google Play's feature graphic: the phone page's promise beside the Needs you screen on a big phone that runs off the
// bottom edge. Only Android's screens: Play wants no other platform's device in it.
function feature(png) {
  const w = FEATURE.width / 2;
  const h = FEATURE.height / 2;
  const phone = w * 0.3;
  return `<!doctype html><html><head><meta charset="utf-8"><style>${CSS}
    body { width: ${w}px; height: ${h}px; }
    .glow { width: ${w * 0.55}px; height: ${w * 0.55}px; left: ${w * 0.5}px; top: ${h * 0.25}px; }
    .words { position: absolute; z-index: 2; left: ${w * 0.07}px; top: 0; bottom: 0; width: ${w * 0.5}px;
      display: grid; align-content: center; gap: ${h * 0.08}px; }
    .brand { gap: ${w * 0.012}px; font-size: ${w * 0.03}px; }
    .brand img { width: ${w * 0.04}px; height: ${w * 0.04}px; }
    h1 { font-size: ${w * 0.06}px; }
    .handset { width: ${phone}px; left: ${w * 0.62}px; top: ${h * 0.12}px; padding: ${phone * 0.02}px; }
  </style></head><body>
    <div class="glow"></div>
    <div class="words"><div class="brand"><img src="${mark}" alt="">Fleetlayer</div><h1>${PROMISE}</h1></div>
    <figure class="handset android">${screen("android", png, phone)}</figure>
  </body></html>`;
}

const browser = await chromium.launch(process.env.CHROMIUM_PATH ? { executablePath: process.env.CHROMIUM_PATH } : {});

// Draws `html` at 2x its size, checks the fonts loaded, then scales it down to `size` in the browser.
async function picture(name, html, size, fonts = Object.values(FONTS)) {
  const ctx = await browser.newContext({
    viewport: { width: size.width / 2, height: size.height / 2 },
    deviceScaleFactor: 4,
    colorScheme: "light",
    locale: "en-US",
    reducedMotion: "reduce",
  });
  await ctx.route(`${ORIGIN}/**`, (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path === "/") return route.fulfill({ contentType: "text/html", body: html });
    if (path === "/mark.svg") {
      return route.fulfill({ contentType: "image/svg+xml", body: readFileSync(new URL("site/public/favicon.svg", root)) });
    }
    const font = path.match(/^\/fonts\/([a-z-]+)\.woff2$/);
    if (font && FONTS[font[1]]) {
      return route.fulfill({ contentType: "font/woff2", body: readFileSync(new URL(`web/fonts/${font[1]}.woff2`, root)) });
    }
    return route.fulfill({ status: 404 });
  });
  const page = await ctx.newPage();
  page.on("pageerror", (e) => fail(`${name}: ${e.message}`));
  await page.goto(`${ORIGIN}/`, { waitUntil: "load" });
  await page.evaluate(() => document.fonts.ready);
  const faces = await page.evaluate(() => [...document.fonts].filter((f) => f.status === "loaded").map((f) => f.family));
  for (const f of fonts) if (!faces.includes(f)) fail(`${name}: the ${f} font didn't load (${faces})`);
  await page.evaluate(async () => {
    await Promise.all([...document.images].map((i) => i.decode()));
    // Each status bar takes the colour of its screenshot's top edge.
    for (const bar of document.querySelectorAll(".status")) {
      const shot = bar.nextElementSibling;
      const c = Object.assign(document.createElement("canvas"), { width: 1, height: 1 });
      const g = c.getContext("2d");
      g.drawImage(shot, shot.naturalWidth / 2, 2, 1, 1, 0, 0, 1, 1);
      const [r, gr, b] = g.getImageData(0, 0, 1, 1).data;
      bar.style.background = `rgb(${r} ${gr} ${b})`;
    }
    // A phone that runs off the bottom edge: moved down until the edge cuts its screenshot no lower than data-cut.
    for (const phone of document.querySelectorAll(".handset[data-cut]")) {
      const shot = phone.querySelector(".screen img").getBoundingClientRect();
      const over = innerHeight - shot.top - Number(phone.dataset.cut) * shot.height;
      if (over > 0) phone.style.marginTop = `${parseFloat(getComputedStyle(phone).marginTop) + over}px`;
    }
    // A phone shown whole: as wide as lets its bottom edge stop data-fit pixels above the poster's.
    for (const phone of document.querySelectorAll(".handset[data-fit]")) {
      for (let i = 0; i < 4; i++) {
        const box = phone.getBoundingClientRect();
        const room = innerHeight - Number(phone.dataset.fit) - box.top;
        phone.style.width = `${box.width * (room / box.height)}px`;
      }
    }
  });
  const big = (await page.screenshot({ animations: "disabled" })).toString("base64");
  await ctx.close();
  const small = await browser.newContext({ viewport: size, deviceScaleFactor: 1 });
  const p = await small.newPage();
  await p.setContent(`<body style="margin:0"><img style="display:block;width:${size.width}px;height:${size.height}px" src="data:image/png;base64,${big}">`);
  await p.locator("img").evaluate((i) => i.decode());
  await p.screenshot({ path: `${out}/${name}.png` });
  await small.close();
}

const pictures = {};
for (const [platform, screens] of Object.entries(SCREENS)) {
  for (const name of screens) {
    const key = `${platform}/${name}-light`;
    const words = WORDS.get(key);
    if (!words) fail(`visualci.yml's gallery has no title for ${key}`);
    pictures[key] = await shot(key);
    await picture(`${platform}-${name.replace(/-scrolled$/, "")}`, poster(platform, name, words, pictures[key]), SIZE[platform]);
  }
}
await picture("android-feature", feature(pictures["android/needs-you-light"]), FEATURE, [
  "Space Grotesk",
]);
await browser.close();
console.log(`store-posters: ${Object.keys(pictures).length + 1} pictures in ${out}`);
