// A session's page while its agent works, in a real browser, as Fleetlayer for Chrome's side panel shows it (a narrow
// frame, the panel's header) and with Nathan's settings (Reduce Motion, dark mode), against
// `fleetlayer-dashboard demo --frozen` (sc-12024: the panel said "Finished" and showed nothing while xfa worked).
//
//   node scripts/screenshots/session-working.mjs [base URL]
//
// 1. A finished turn that left a task running says so beside its status.
// 2. The chat's live update turns the working line on when the agent works, and it moves (a passing light, at its own
//    speed with Reduce Motion on: it says the agent is alive, as a spinner does); the status reads Working.
// 3. The turn ends: the line goes, with no reload.
//
// Exits non-zero on the first thing that isn't so.
const base = process.argv[2] ?? "http://127.0.0.1:7690";
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? "playwright");

const fail = (why) => {
  console.error(`session-working: ${why}`);
  process.exit(1);
};
const check = (ok, why) => { if (!ok) fail(why); };

const browser = await chromium.launch(process.env.CHROMIUM_PATH ? { executablePath: process.env.CHROMIUM_PATH } : {});
const context = await browser.newContext({
  viewport: { width: 400, height: 800 },
  colorScheme: "dark",
  reducedMotion: "reduce",
  extraHTTPHeaders: { "X-Fleetlayer-Panel": "1" },
});
const page = await context.newPage();
page.on("pageerror", (e) => fail(`a script error on the page: ${e.message}`));

// The chat's live update, as the session would answer it: working or not.
let working = false;
await page.route("**/_/sessions/*/*/chat?*", async (route) => {
  const res = await route.fetch();
  const data = await res.json();
  if (!data.reset) {
    data.working = working;
    data.busy = working;
    if (working) data.status = '<span class="dot busy" role="img" aria-label="Working" title="Working"></span> Working · Claude Code';
  }
  await route.fulfill({ response: res, json: data });
});

await page.goto(`${base}/sessions/workers/d1f0`, { waitUntil: "load" });
check(await page.evaluate(() => document.body.classList.contains("framed")), "the page is laid out for the panel");

// 1.
const status = () => page.locator("#session-status").innerText();
check(/running in the background/.test(await status()), `a task left running shows beside the status: ${await status()}`);
const line = page.locator("#chat-working");
check(await line.count() === 1 && await line.isHidden(), "no working line while it doesn't work");

// 2.
working = true;
await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
await line.waitFor({ state: "visible", timeout: 10000 }).catch(() => fail("the working line didn't show while the agent works"));
check(/Working/.test(await status()), `the status reads Working: ${await status()}`);
const motion = await page.locator(".chat-working-word").evaluate((w) => {
  const s = getComputedStyle(w);
  return { name: s.animationName, duration: s.animationDuration, count: s.animationIterationCount };
});
check(motion.name === "working-pass" && motion.duration === "2.6s" && motion.count === "infinite",
  `with Reduce Motion on, the working line still moves at its own speed: ${JSON.stringify(motion)}`);
const at = () => page.locator(".chat-working-word").evaluate((w) => getComputedStyle(w).backgroundPosition);
const a = await at();
await page.waitForTimeout(400);
check(await at() !== a, "the light passes across the word");
const box = await line.boundingBox();
check(box && box.x >= 0 && box.x + box.width <= 400, `the line fits the panel: ${JSON.stringify(box)}`);

// 3.
working = false;
await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
await line.waitFor({ state: "hidden", timeout: 10000 }).catch(() => fail("the working line stayed after the turn ended"));

await browser.close();
console.log("session-working: ok");
