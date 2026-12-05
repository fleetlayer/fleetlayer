// Screenshots of the dashboard's main pages for VisualCI: `fleetlayer-dashboard demo --frozen` serves a made-up fleet
// on a fixed clock, so two runs of the same commit are identical and a changed pixel means changed code.
//
//   node scripts/screenshots/take.mjs [base URL] [out dir]
//
// Writes <out>/<page>-<theme>-<width>.png. Chromium only. PLAYWRIGHT_MODULE and CHROMIUM_PATH point it at another
// Playwright build or browser (a laptop's), for trying it outside CI.
import { mkdirSync } from "node:fs";

const base = process.argv[2] ?? "http://127.0.0.1:7690";
const out = process.argv[3] ?? "screenshots";
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? "playwright");

const pages = [
  ["overview", "/"],
  ["sessions", "/sessions"],
  // New session (sc-9591): the machine with the most room chosen, and a full one with its warning.
  ["session-new", "/sessions/new"],
  ["session-new-full", "/sessions/new?node=laptop"],
  ["managers", "/managers"],
  ["session", "/sessions/workers/d1f0"],
  // The same page with its Share pane open (sc-9063).
  ["session-share", "/sessions/workers/d1f0?share=1"],
  ["machines", "/machines"],
  ["events", "/events"],
  ["approvals", "/approvals"],
  ["access", "/access"],
  ["sync", "/sync"],
  ["capacity", "/capacity"],
  ["usage", "/usage"],
  ["guests", "/guests"],
  // The same page with a guest's notes unfolded: the outside-data box (sc-9358).
  ["guests-notes", "/guests?notes=guest-harbor"],
  ["architecture", "/architecture"],
];
// Each Architecture layout on its own, as its export draws it (architecture/<layout>-<theme>-1440): the gallery's
// Architecture tab.
const layouts = ["cloud", "columns", "zones", "radial", "access", "secrets", "network"];
const widths = [
  [1440, 900],
  [390, 844],
];

mkdirSync(out, { recursive: true });
const browser = await chromium.launch(process.env.CHROMIUM_PATH ? { executablePath: process.env.CHROMIUM_PATH } : {});
try {
  for (const theme of ["light", "dark"]) {
    for (const [width, height] of widths) {
      const context = await browser.newContext({ viewport: { width, height }, colorScheme: theme, deviceScaleFactor: 1 });
      const page = await context.newPage();
      for (const [name, path] of pages) {
        await page.goto(base + path, { waitUntil: "networkidle" });
        await page.evaluate(() => document.fonts.ready);
        // From the top: a page that scrolls itself (a session's chat opens at its newest message) would otherwise
        // catch the sticky sidebar or top bar partway down the full-page shot.
        await page.evaluate(() => window.scrollTo(0, 0));
        await page.screenshot({
          path: `${out}/${name}-${theme}-${width}.png`,
          fullPage: true,
          animations: "disabled",
          caret: "hide",
        });
      }
      await context.close();
    }
    const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 1 });
    const page = await context.newPage();
    mkdirSync(`${out}/architecture`, { recursive: true });
    for (const layout of layouts) {
      // Chromium's full-page screenshot of a bare SVG document never finishes, so the SVG goes inside a page.
      const res = await page.request.get(`${base}/architecture.svg?layout=${layout}&theme=${theme}`);
      if (!res.ok()) throw new Error(`architecture.svg ${layout} ${theme}: ${res.status()}`);
      const svg = (await res.text()).replace(/^<\?xml[^>]*>/, "");
      await page.setContent(`<!doctype html><html><body style="margin:0">${svg}</body></html>`);
      await page.evaluate(() => document.fonts.ready);
      await page.locator("svg.arch").screenshot({ path: `${out}/architecture/${layout}-${theme}-1440.png`, animations: "disabled" });
    }
    await context.close();
  }
} finally {
  await browser.close();
}
