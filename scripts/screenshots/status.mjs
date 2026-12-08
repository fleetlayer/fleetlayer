// Screenshots of the status page `fleetlayer up` opens (fleetlayer.localhost:7680) for VisualCI:
// `fleetlayer-gateway demo` serves a made-up laptop's services and checks on a clock pinned to 1 December 2026, so two
// runs of the same commit are identical and a changed pixel means changed code. The status page, the page for a name
// nothing runs under, and the page a service that isn't answering gets, in each theme and width. Chromium resolves
// every *.localhost name to this machine itself, so no hosts file is needed.
//
//   node scripts/screenshots/status.mjs [port] [out dir] [fresh]
//
// With `fresh`, against `fleetlayer-gateway demo --fresh`: the page right after `fleetlayer up`, before any service
// has answered (sc-11014), as status-fresh-<theme>-<width>.
// Writes <out>/status-<screen>-<theme>-<width>.png. PLAYWRIGHT_MODULE and CHROMIUM_PATH as in take.mjs.
import { mkdirSync } from "node:fs";

const port = process.argv[2] ?? "7698";
const out = process.argv[3] ?? "screenshots";
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? "playwright");

const screens = process.argv[4] === "fresh"
  ? [["fresh", "fleetlayer"]]
  : [
      ["page", "fleetlayer"],
      // A name nothing runs under: the status page, saying so.
      ["unknown", "notes"],
      // The demo's sign-in service is down.
      ["down", "signin"],
    ];
const widths = [
  [1440, 900],
  [390, 844],
];

mkdirSync(out, { recursive: true });
const browser = await chromium.launch(process.env.CHROMIUM_PATH ? { executablePath: process.env.CHROMIUM_PATH } : {});

// The whole run gives up after five minutes rather than holding the job to its time limit with nothing in the log.
setTimeout(() => {
  console.error("status.mjs: still running after five minutes, giving up");
  process.exit(1);
}, 5 * 60 * 1000).unref();

try {
  for (const theme of ["light", "dark"]) {
    for (const [width, height] of widths) {
      const context = await browser.newContext({ viewport: { width, height }, colorScheme: theme, deviceScaleFactor: 1 });
      const p = await context.newPage();
      p.setDefaultTimeout(20000);
      for (const [name, host] of screens) {
        await p.goto(`http://${host}.localhost:${port}/`, { waitUntil: "load" });
        // Fonts loaded, but never waiting more than ten seconds on them.
        await p.evaluate(() => Promise.race([document.fonts.ready, new Promise((ok) => setTimeout(ok, 10000))]));
        console.log(`status-${name}-${theme}-${width}`);
        await p.screenshot({ path: `${out}/status-${name}-${theme}-${width}.png`, fullPage: true, animations: "disabled", caret: "hide" });
      }
      await context.close();
    }
  }
} finally {
  await browser.close();
}
