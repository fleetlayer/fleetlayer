// Screenshots of the AI auth hub for VisualCI: `fleetlayer-ai-auth demo` serves made-up Claude and Codex accounts on
// a clock pinned to 1 December 2026, so two runs of the same commit are identical and a changed pixel means changed
// code. Its login page, its accounts, and a sign-in waiting for its code, in each theme and width.
//
//   node scripts/screenshots/hub.mjs [base URL] [out dir]
//
// Writes <out>/hub-<screen>-<theme>-<width>.png. PLAYWRIGHT_MODULE and CHROMIUM_PATH as in take.mjs.
import { mkdirSync } from "node:fs";

const base = process.argv[2] ?? "http://127.0.0.1:7697";
const out = process.argv[3] ?? "screenshots";
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? "playwright");

const widths = [
  [1440, 900],
  [390, 844],
];

mkdirSync(out, { recursive: true });
const browser = await chromium.launch(process.env.CHROMIUM_PATH ? { executablePath: process.env.CHROMIUM_PATH } : {});
const host = new URL(base).hostname;

// The whole run gives up after five minutes rather than holding the job to its time limit with nothing in the log.
setTimeout(() => {
  console.error("hub.mjs: still running after five minutes, giving up");
  process.exit(1);
}, 5 * 60 * 1000).unref();

async function shot(p, name, theme, width, full = true) {
  // The mouse off the page's controls: after a click it rests where the button was, and whatever takes that place
  // (codex-code's Cancel) shows its hover or not by timing, so the shot flipped between two versions (sc-12665).
  await p.mouse.move(0, 0);
  // Fonts and images loaded, but never waiting more than ten seconds on them.
  await p.evaluate(async () => {
    document.activeElement?.blur();
    const loaded = Promise.all([
      document.fonts.ready,
      ...[...document.images].map((i) => (i.complete ? null : new Promise((ok) => { i.onload = i.onerror = ok; }))),
    ]);
    await Promise.race([loaded, new Promise((ok) => setTimeout(ok, 10000))]);
  });
  console.log(`hub-${name}-${theme}-${width}`);
  await p.screenshot({ path: `${out}/hub-${name}-${theme}-${width}.png`, fullPage: full, animations: "disabled", caret: "hide" });
}

try {
  for (const theme of ["light", "dark"]) {
    for (const [width, height] of widths) {
      // Dates in one locale and zone, whatever the runner's.
      const options = { viewport: { width, height }, colorScheme: theme, deviceScaleFactor: 1, locale: "en-GB", timezoneId: "UTC" };
      const context = await browser.newContext(options);
      const p = await context.newPage();
      p.setDefaultTimeout(20000);
      await p.goto(`${base}/login`, { waitUntil: "load" });
      await shot(p, "login", theme, width);
      await context.addCookies([{ name: "hub_session", value: "demo-session", domain: host, path: "/" }]);
      await p.goto(`${base}/`, { waitUntil: "load" });
      await p.waitForSelector('#list[aria-busy="false"] .acct');
      await p.waitForSelector("#codex-machines li");
      await shot(p, "accounts", theme, width);
      // Account 4's sign-in, waiting for the code from its link.
      await p.click('[data-act="resume"][data-slot="4"]');
      await p.waitForSelector('#flow[open] [data-v="open"]');
      await shot(p, "signin", theme, width, false);
      // Adding a Codex account: the ChatGPT sign-in is the first choice, then its code waits to be entered. The demo
      // runs no Codex, so the hub's answers are made up here.
      await p.goto(`${base}/`, { waitUntil: "load" });
      await p.waitForSelector("#codex-machines li");
      await p.click('[data-act="codex_add"]');
      await p.waitForSelector("#codex-dlg[open]");
      await shot(p, "codex-add", theme, width, false);
      await p.route("**/api/codex/chatgpt", (r) => r.fulfill({ json: { id: "demo", url: "https://auth.openai.com/codex/device", code: "K7QF-29XM" } }));
      await p.route("**/api/codex/chatgpt/demo", (r) => r.fulfill({ json: { state: "waiting" } }));
      await p.click("#codex-save");
      await p.waitForSelector("#codex-wait:not([hidden]) #codex-wait-code");
      await shot(p, "codex-code", theme, width, false);
      await context.close();
    }
  }
} finally {
  await browser.close();
}
