// Screenshots of the pages site for VisualCI: `fleetlayer-pages demo` serves a made-up space with fixed pages and
// history, one made-up person signed in, so two runs of the same commit are identical and a changed pixel means
// changed code. The editor is shown side by side on a wide screen and as Source and Preview on a phone, and with the
// banner a change on disk brings while someone edits, in each theme and width.
//
//   node scripts/screenshots/pages.mjs [base URL] [out dir] [the demo's vault folder]
//
// Writes <out>/pages-<screen>-<theme>-<width>.png. The vault folder (the demo prints it) is where the banner's change
// is written; without it that screen is skipped. PLAYWRIGHT_MODULE and CHROMIUM_PATH as in take.mjs.
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";

const base = process.argv[2] ?? "http://127.0.0.1:7695";
const out = process.argv[3] ?? "screenshots";
const vault = process.argv[4];
const file = vault && `${vault}/demo/2026-11-28-signing-qa/index.md`;
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? "playwright");

const page = "/demo/2026-11-28-signing-qa/";
const widths = [
  [1440, 900],
  [390, 844],
];

mkdirSync(out, { recursive: true });
const browser = await chromium.launch(process.env.CHROMIUM_PATH ? { executablePath: process.env.CHROMIUM_PATH } : {});
const host = new URL(base).hostname;

// The whole run gives up after five minutes rather than holding the job to its time limit with nothing in the log.
setTimeout(() => {
  console.error("pages.mjs: still running after five minutes, giving up");
  process.exit(1);
}, 5 * 60 * 1000).unref();

async function shot(p, name, theme, width, full = true) {
  // Fonts and images loaded, but never waiting more than ten seconds on them.
  await p.evaluate(async () => {
    const loaded = Promise.all([
      document.fonts.ready,
      ...[...document.images].map((i) => (i.complete ? null : new Promise((ok) => { i.onload = i.onerror = ok; }))),
    ]);
    await Promise.race([loaded, new Promise((ok) => setTimeout(ok, 10000))]);
  });
  console.log(`pages-${name}-${theme}-${width}`);
  await p.screenshot({ path: `${out}/pages-${name}-${theme}-${width}.png`, fullPage: full, animations: "disabled", caret: "hide" });
}

// The editor without its cursor or the cursor's line highlighted, so a shot doesn't depend on timing. (The page's
// policy refuses an added style sheet; style attributes are allowed.)
async function steady(p) {
  await p.evaluate(() => {
    document.activeElement?.blur();
    for (const e of document.querySelectorAll(".cm-activeLine, .cm-activeLineGutter")) e.style.background = "transparent";
  });
}

try {
  for (const theme of ["light", "dark"]) {
    for (const [width, height] of widths) {
      const context = await browser.newContext({ viewport: { width, height }, colorScheme: theme, deviceScaleFactor: 1 });
      await context.addCookies([{ name: "pages_session", value: "demo-session", domain: host, path: "/" }]);
      const p = await context.newPage();
      p.setDefaultTimeout(20000);
      // Not "networkidle": a page keeps its live-update stream open. Its badge says when that's connected.
      await p.goto(base + page, { waitUntil: "load" });
      await p.waitForSelector('#live[data-state="on"]');
      await shot(p, "page", theme, width);
      await p.goto(`${base}/_/history${page}`, { waitUntil: "load" });
      await shot(p, "history", theme, width);
      await p.goto(`${base}/_/history${page}3/`, { waitUntil: "load" });
      await shot(p, "version", theme, width);
      // The editor: the cursor's line highlight and the caret hidden, so the shot doesn't depend on timing.
      await p.goto(`${base}${page}?edit=1`, { waitUntil: "load" });
      await p.waitForSelector(".editor .cm-content");
      await p.waitForSelector(".editor-preview h1", { state: "attached" });
      await steady(p);
      await shot(p, "edit", theme, width, false);
      if (width < 600) {
        await p.click('[data-view="preview"]');
        await shot(p, "edit-preview", theme, width, false);
        await p.click('[data-view="source"]');
      }
      await p.click(".editor-cancel");
      await context.close();
    }
  }
  // A change on disk while someone edits: the banner, and the change it shows. After every other shot, since each
  // change adds a version to the page's history.
  if (vault) {
    const before = readFileSync(file, "utf8");
    for (const theme of ["light", "dark"]) {
      for (const [width, height] of widths) {
        const context = await browser.newContext({ viewport: { width, height }, colorScheme: theme, deviceScaleFactor: 1 });
        await context.addCookies([{ name: "pages_session", value: "demo-session", domain: host, path: "/" }]);
        const p = await context.newPage();
        p.setDefaultTimeout(20000);
        try {
          await p.goto(`${base}${page}?edit=1`, { waitUntil: "load" });
          await p.waitForSelector(".editor-preview h1", { state: "attached" });
          await p.waitForTimeout(1000); // the previous run's restored file has reached the page
          writeFileSync(file, before.replace("Ready for review.", "Ready for review: two fixes left."));
          await p.waitForSelector(".editor-banner:not([hidden])", { timeout: 15000 });
          await p.click(".editor-theirs");
          await p.waitForSelector(".editor-theirs-diff:not([hidden]) .diff");
          await steady(p);
          await shot(p, "edit-changed", theme, width, false);
        } catch (e) {
          // One missing shot shows as removed in VisualCI; the rest of the run still goes out.
          console.error(`pages-edit-changed-${theme}-${width}: ${e.message.split("\n")[0]}`);
        } finally {
          writeFileSync(file, before);
        }
        await context.close();
      }
    }
  }
} finally {
  await browser.close();
}
