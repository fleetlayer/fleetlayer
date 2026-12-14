// The dashboard's way back from a lapsed sign-in (dashboard.js, `signin`), in a real browser against
// `fleetlayer-dashboard demo --frozen`: the demo never signs anyone out, so the answers' posts and /_/login are
// intercepted here to play a session that has lapsed while the sign-in service still has the person signed in.
//
//   node scripts/screenshots/signin-return.mjs [base URL] [out dir]
//
// 1. An answer sent with the session gone: the page goes through /_/login and back, and the answer is sent again on
//    its own, with the same words, and nothing is left in localStorage.
// 2. Lost again within five minutes: no second trip. "You're signed out" shows, with the words still in the box;
//    "Sign in again" goes through /_/login and back, and the words come back with "press Send", not sent.
//
// Exits non-zero on the first thing that isn't so. With an out dir, writes the notice's screenshot there
// (signed-out-<theme>-<width>.png, light and dark at 1440 and 390) for VisualCI.
import { mkdirSync } from "node:fs";

const base = process.argv[2] ?? "http://127.0.0.1:7690";
const out = process.argv[3];
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? "playwright");

const fail = (why) => {
  console.error(`signin-return: ${why}`);
  process.exit(1);
};
const check = (ok, why) => { if (!ok) fail(why); };

const browser = await chromium.launch(process.env.CHROMIUM_PATH ? { executablePath: process.env.CHROMIUM_PATH } : {});
const page = await browser.newPage({ viewport: { width: 1440, height: 900 }, colorScheme: "light" });
page.on("pageerror", (e) => fail(`a script error on the page: ${e.message}`));

let lapsed = true;
const posts = [];
const trips = [];
await page.route("**/_/questions/**", (route) => {
  const req = route.request();
  if (req.method() !== "POST") return route.continue();
  // The card's typing signal (sc-12196) carries no answer.
  if (req.url().endsWith("/typing")) return route.fulfill({ status: 204 });
  posts.push(new URLSearchParams(req.postData() ?? ""));
  if (lapsed) {
    return route.fulfill({ status: 401, contentType: "application/json", body: JSON.stringify({ ok: false, signedOut: true, words: "You're signed out." }) });
  }
  return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ ok: true, words: "Answered." }) });
});
// The sign-in service, still signed in: straight back to `next`, signed in again.
await page.route("**/_/login?*", (route) => {
  const next = new URL(route.request().url()).searchParams.get("next") ?? "/";
  trips.push(next);
  lapsed = false;
  return route.fulfill({ status: 200, contentType: "text/html", body: `<!DOCTYPE html><script>location.replace(${JSON.stringify(next)})</script>` });
});

// Opens Needs you on the first entry whose card has a text box (one card shows at a time), skipping `skip`'s actions.
const open = async (skip = []) => {
  await page.goto(`${base}/needs-you`);
  const rows = await page.evaluate(() => [...document.querySelectorAll("a.todo-row")].map((a) => a.getAttribute("href")));
  for (const href of rows) {
    await page.goto(`${base}${href}`);
    const ok = await page.evaluate((skip) => [...document.querySelectorAll(".todo-item:not([hidden]) form.q-answer")].some((x) => x.querySelector("textarea") && !x.querySelector("[data-step-done]") && !skip.includes(x.getAttribute("action"))), skip);
    if (ok) return href;
  }
  fail("no question card with a text box on /needs-you");
};

// Answers every question of the card with a text box (not a lone step, whose Send and Done this doesn't cover), the text box with `words`; returns the card's action.
const fill = async (words, skip = []) => {
  const action = await page.evaluate(({ words, skip }) => {
    const f = [...document.querySelectorAll(".todo-item:not([hidden]) form.q-answer")].find((x) => x.querySelector("textarea") && !x.querySelector("[data-step-done]") && !skip.includes(x.getAttribute("action")));
    if (!f) return null;
    f.querySelectorAll("fieldset[data-q]").forEach((q) => {
      const t = q.querySelector("textarea");
      if (t) {
        t.focus();
        t.value = words;
        t.dispatchEvent(new Event("input", { bubbles: true }));
      } else {
        const r = q.querySelector('input[type="radio"], input[type="checkbox"]');
        if (r) { r.checked = true; r.dispatchEvent(new Event("change", { bubbles: true })); }
      }
    });
    return f.getAttribute("action");
  }, { words, skip });
  check(action, "no question card with a text box on /needs-you");
  return action;
};
const send = (action) => page.locator(`form[action="${action}"] .prompt-send button:not(.q-dismiss)`).click();
const sentWith = (words) => posts.some((p) => [...p.values()].includes(words));

// 1. The quiet bounce: sent again on its own.
const firstAt = await open();
const first = await fill("kept through the bounce");
await send(first);
await page.waitForURL(`${base}${firstAt}`, { waitUntil: "load" });
await page.waitForFunction(() => document.readyState === "complete");
await page.waitForTimeout(1500);
check(trips.length === 1 && trips[0] === firstAt, `one trip through sign-in back to ${firstAt}, got ${JSON.stringify(trips)}`);
check(posts.length === 2, `the answer sent once more after the bounce (posts: ${posts.length})`);
check(sentWith("kept through the bounce"), "the answer sent again with the same words");
check(posts[1].get("csrf") !== null, "the new page's form token");
check(await page.evaluate(() => localStorage.getItem("fleetlayer-signin-keep")) === null, "nothing kept once it was sent");

// 2. Lost again within five minutes: the notice, and a deliberate sign-in that restores without sending.
lapsed = true;
const secondAt = await open([first]);
const second = await fill("kept for the notice", [first]);
await send(second);
const notice = page.locator(".signed-out");
await notice.waitFor({ state: "visible", timeout: 5000 });
check(trips.length === 1, "no second automatic trip within five minutes");
check((await notice.textContent()).includes("You're signed out."), "the notice says so");
check(await page.locator(`form[action="${second}"] textarea`).first().inputValue() === "kept for the notice", "the words are still in the box");
const note = await page.locator(`form[action="${second}"]`).locator("xpath=ancestor::*[contains(@class,'chat-prompt')]").locator(".prompt-note").textContent();
check(!note.includes("didn't go through"), `the card doesn't say "didn't go through": ${note}`);
const before = posts.length;
await notice.getByRole("link", { name: "Sign in again" }).click();
await page.waitForURL(`${base}${secondAt}`, { waitUntil: "load" });
await page.waitForTimeout(1500);
check(trips.length === 2, "Sign in again went through sign-in");
check(posts.length === before, "a deliberate sign-in doesn't send on its own");
const box = page.locator(`form[action="${second}"] textarea`).first();
check(await box.inputValue() === "kept for the notice", "the words came back");
const restored = await page.locator(`form[action="${second}"]`).locator("xpath=ancestor::*[contains(@class,'chat-prompt')]").locator(".prompt-note").textContent();
check(restored.includes("press Send"), `it says to press Send: ${restored}`);

// The notice for VisualCI, each width in a page of its own (a page shrunk from 1440 keeps its old scroll offset).
if (out) {
  mkdirSync(out, { recursive: true });
  for (const width of [1440, 390]) {
    const shot = await browser.newPage({ viewport: { width, height: 900 } });
    await shot.goto(`${base}/needs-you`);
    await shot.evaluate(() => signin.notice());
    await shot.locator(".signed-out").waitFor({ state: "visible" });
    const wide = await shot.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
    check(wide <= 0, `the page scrolls sideways by ${wide}px at ${width} with the notice up`);
    for (const theme of ["light", "dark"]) {
      await shot.emulateMedia({ colorScheme: theme });
      // Past the buttons' colour transitions, or dark mode is caught half way.
      await shot.waitForTimeout(600);
      await shot.screenshot({ path: `${out}/signed-out-${theme}-${width}.png` });
    }
    await shot.close();
  }
}

await browser.close();
console.log("signin-return: ok");
