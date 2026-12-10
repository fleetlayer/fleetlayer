// A session's page while its agent works, in a real browser, as Fleetlayer for Chrome's side panel shows it (a narrow
// frame, the panel's header) and with Nathan's settings (Reduce Motion, dark mode), against
// `fleetlayer-dashboard demo --frozen` (sc-12024: the panel said "Finished" and showed nothing while xfa worked).
//
//   node scripts/screenshots/session-working.mjs [base URL]
//
// 1. A finished turn that left a task running says so beside its status.
// 2. The chat's live update turns the working line on when the agent works, as the chat reference draws it: three
//    squares with light running through them (at their own speed with Reduce Motion on: they say the agent is alive,
//    as a spinner does), "Working · 12s" counting up each second, and the tool running now; the status reads Working.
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
// The turn started 12 seconds before the page opened: each answer says how long it has run by then, as the dashboard's.
const started = Date.now() - 12000;
await page.route("**/_/sessions/*/*/chat?*", async (route) => {
  const res = await route.fetch();
  const data = await res.json();
  if (!data.reset) {
    data.working = working;
    data.busy = working;
    data.elapsed = working ? Math.floor((Date.now() - started) / 1000) : null;
    data.tool = working ? "cargo test" : null;
    if (working) data.status = '<span class="dot busy" role="img" aria-label="Working" title="Working"></span> Working · Claude Code';
  }
  await route.fulfill({ response: res, json: data });
});

await page.goto(`${base}/sessions/workers/d1f0`, { waitUntil: "load" });
// The frozen demo marks the line still (its clock doesn't move); a real dashboard's counts on, which is what's checked.
await page.evaluate(() => { delete document.getElementById("chat-working")?.dataset.still; });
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
const squares = page.locator(".working-sq i");
check(await squares.count() === 3, "three squares");
const motion = await squares.nth(1).evaluate((i) => {
  const s = getComputedStyle(i);
  return { name: s.animationName, duration: s.animationDuration, count: s.animationIterationCount, delay: s.animationDelay };
});
check(motion.name === "chat-working" && motion.duration === "1.5s" && motion.count === "infinite" && motion.delay === "0.25s",
  `with Reduce Motion on, the squares still pass light along at their own speed: ${JSON.stringify(motion)}`);
const glow = () => squares.evaluateAll((all) => all.map((i) => getComputedStyle(i).opacity).join());
const g = await glow();
await page.waitForTimeout(300);
check(await glow() !== g, "the light runs through the squares");
const text = () => line.innerText();
check(/^Working · \d+s · running cargo test$/.test((await text()).trim()), `the line reads Working, the time and the tool: ${await text()}`);
const t1 = (await text()).match(/(\d+)s/)[1];
await page.waitForTimeout(1200);
check((await text()).match(/(\d+)s/)[1] !== t1, "the time counts up each second");
const box = await line.boundingBox();
check(box && box.x >= 0 && box.x + box.width <= 400, `the line fits the panel: ${JSON.stringify(box)}`);

// 3.
working = false;
await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
await line.waitFor({ state: "hidden", timeout: 10000 }).catch(() => fail("the working line stayed after the turn ended"));

await browser.close();
console.log("session-working: ok");
