// Screenshots of a page sent as an email (sc-12226) for VisualCI: `fleetlayer-pages email-preview --demo` writes the
// email a made-up page becomes, its images inside it, and this shoots it as a mail app would show it, at a phone's and
// a desktop's width, light and dark. Mail apps don't load Fleetlayer's faces, so the shot shows the fallback fonts.
//
//   node scripts/screenshots/email.mjs <the email's HTML file> [out dir]
//
// Writes <out>/email-page-<theme>-<width>.png. PLAYWRIGHT_MODULE and CHROMIUM_PATH as in take.mjs.
import { mkdirSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const file = process.argv[2];
const out = process.argv[3] ?? "screenshots";
if (!file) {
  console.error("usage: email.mjs <the email's HTML file> [out dir]");
  process.exit(2);
}
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? "playwright");

mkdirSync(out, { recursive: true });
const browser = await chromium.launch(process.env.CHROMIUM_PATH ? { executablePath: process.env.CHROMIUM_PATH } : {});
try {
  for (const theme of ["light", "dark"]) {
    for (const [width, height] of [
      [1024, 768],
      [390, 844],
    ]) {
      const context = await browser.newContext({ viewport: { width, height }, colorScheme: theme, deviceScaleFactor: 1 });
      // Nothing from the network: an email shows only what it carries.
      await context.route(/^https?:/, (r) => r.abort());
      const page = await context.newPage();
      await page.goto(pathToFileURL(resolve(file)).href, { waitUntil: "load" });
      await page.evaluate(() => Promise.all([...document.images].map((i) => i.decode())));
      console.log(`email-page-${theme}-${width}`);
      await page.screenshot({ path: `${out}/email-page-${theme}-${width}.png`, fullPage: true, animations: "disabled" });
      await context.close();
    }
  }
} finally {
  await browser.close();
}
