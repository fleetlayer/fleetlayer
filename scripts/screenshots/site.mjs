// Screenshots of fleetlayer.ai's homepage backgrounds for VisualCI: the field of squares behind the hero and behind the
// closing "start" section, each square an agent. The field is drawn on a canvas from a fixed seed, so two runs are the
// same; a canvas stretched by CSS rather than redrawn at its size turned the squares into tall pills on a phone
// (Nathan, 10 Dec 2026), which these shots catch. Only the hero's canvas and the start section are shot: the rest of
// the homepage shows VisualCI's own screenshots, which change whenever one is approved.
//
//   node scripts/screenshots/site.mjs <url of the built site> [out dir]
//
// Writes <out>/site-<part>-<theme>-<width>.png. PLAYWRIGHT_MODULE and CHROMIUM_PATH as in take.mjs.
import { mkdirSync } from "node:fs";

const base = process.argv[2] ?? "http://127.0.0.1:7689";
const out = process.argv[3] ?? "screenshots";
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? "playwright");

const widths = [
  [1440, 900],
  [390, 844],
];
// The hero's product picture and the links under it, at every width people read the page at: the phone once sat on
// top of "Try the live demo" and "View screenshots" on an iPhone (Nathan, 14 Dec 2026).
const showcaseWidths = [360, 390, 430, 768, 1024, 1440];
// The part of the page, and what to shoot.
const parts = [
  ["hero-field", "[data-field=top]"],
  ["start", ".sec--start"],
  ["waitlist", "#waitlist"],
];

mkdirSync(out, { recursive: true });
const browser = await chromium.launch(process.env.CHROMIUM_PATH ? { executablePath: process.env.CHROMIUM_PATH } : {});
setTimeout(() => {
  console.error("site.mjs: still running after five minutes, giving up");
  process.exit(1);
}, 5 * 60 * 1000).unref();

try {
  for (const theme of ["light", "dark"]) {
    for (const [width, height] of widths) {
      const context = await browser.newContext({ viewport: { width, height }, colorScheme: theme, deviceScaleFactor: 1 });
      const page = await context.newPage();
      await page.goto(base + "/", { waitUntil: "networkidle" });
      await page.evaluate(() => document.fonts.ready);
      // The page shows the product's screenshots live from VisualCI's gallery, so any approval on main would change these
      // shots. They check the page's own layout and backgrounds: each gallery image keeps its size and is hidden.
      await page.evaluate(() => {
        for (const img of document.images) if (img.currentSrc.includes("app.visualci.com/g/")) img.style.visibility = "hidden";
      });
      for (const [name, selector] of parts) {
        const el = page.locator(selector).first();
        await el.scrollIntoViewIfNeeded();
        // The page grows as it settles (fonts, images): the field redraws at its new size on the next frame.
        await page.waitForTimeout(300);
        // Squares stay square: the canvas's drawing is the size it's shown at, never stretched by CSS.
        const stretch = await page.evaluate((sel) => {
          const c = document.querySelector(sel)?.querySelector("canvas") ?? document.querySelector(sel);
          if (!(c instanceof HTMLCanvasElement)) return null;
          const r = c.getBoundingClientRect();
          return { x: c.width / r.width, y: c.height / r.height };
        }, selector);
        if (stretch && Math.abs(stretch.x - stretch.y) > 0.02) {
          throw new Error(`site, ${name} ${theme} ${width}px: the squares are stretched (${stretch.x.toFixed(2)} across, ${stretch.y.toFixed(2)} down)`);
        }
        await el.screenshot({ path: `${out}/site-${name}-${theme}-${width}.png`, animations: "disabled", caret: "hide" });
      }
      await context.close();
    }
    for (const width of showcaseWidths) {
      const context = await browser.newContext({ viewport: { width, height: 900 }, colorScheme: theme, deviceScaleFactor: 1 });
      const page = await context.newPage();
      await page.goto(base + "/", { waitUntil: "networkidle" });
      await page.evaluate(() => document.fonts.ready);
      await page.evaluate(() => {
        for (const img of document.images) if (img.currentSrc.includes("app.visualci.com/g/")) img.style.visibility = "hidden";
      });
      const el = page.locator(".showcase").first();
      await el.scrollIntoViewIfNeeded();
      await page.waitForTimeout(300);
      // Nothing in the picture may cover a link under it.
      const covered = await page.evaluate(() => {
        const hit = (a, b) => a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom;
        const pictures = [...document.querySelectorAll(".showcase .window, .showcase .handset")].map((e) => e.getBoundingClientRect());
        return [...document.querySelectorAll(".showcase .links a")]
          .filter((a) => pictures.some((p) => hit(p, a.getBoundingClientRect())))
          .map((a) => a.textContent.trim());
      });
      if (covered.length) throw new Error(`site, showcase ${theme} ${width}px: the picture covers ${covered.join(" and ")}`);
      await el.screenshot({ path: `${out}/site-showcase-${theme}-${width}.png`, animations: "disabled", caret: "hide" });
      await context.close();
    }
  }
} finally {
  await browser.close();
}
