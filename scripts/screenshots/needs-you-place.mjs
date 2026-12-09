// Needs you keeps the person's place (Nathan, 9 Dec 2026: "absolutely never ever let that happen. With tests."), in a
// real browser against `fleetlayer-dashboard demo --frozen`. The address's ?item= is the source of truth.
//
//   node scripts/screenshots/needs-you-place.mjs [base URL]
//
// 1. A later item chosen, words typed in its box: focus, visibilitychange and a live refresh leave the same item
//    open, the words in the box, and each refresh asks for that item.
// 2. The open item gone (answered elsewhere): the next one below it opens, never the first.
// 3. Opened without ?item= (the first shows): that one gone, the next below opens, and the list stays the list.
// 4. An answer sent with Cmd/Ctrl+Enter: the button shows a calm spinner until the post comes back, steady through
//    live refreshes (never started over); then the next one below opens, its box ready to type in. A refused post
//    keeps the item, says why and keeps the words (Nathan, 9 Dec: he waits to see it went through).
//
// Exits non-zero on the first thing that isn't so.
const base = process.argv[2] ?? "http://127.0.0.1:7690";
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? "playwright");

const fail = (why) => {
  console.error(`needs-you-place: ${why}`);
  process.exit(1);
};
const check = (ok, why) => { if (!ok) fail(why); };

const browser = await chromium.launch(process.env.CHROMIUM_PATH ? { executablePath: process.env.CHROMIUM_PATH } : {});
const page = await browser.newPage({ viewport: { width: 1440, height: 900 }, colorScheme: "light" });
page.on("pageerror", (e) => fail(`a script error on the page: ${e.message}`));

const rows = () => page.evaluate(() => [...document.querySelectorAll("a.todo-row")].map((a) => a.getAttribute("href")));
const open = () => page.evaluate(() => document.querySelector("a.todo-row[aria-current]")?.getAttribute("href"));
const item = (href) => new URL(href, base).searchParams.get("item");
// Fires what a person coming back fires, and waits for the live view to settle: at least `n` refreshes, then quiet.
const fetched = [];
page.on("response", (r) => { if (r.url().includes("/needs-you?fragment=1")) fetched.push(r.url()); });
const comeBack = async (n = 1) => {
  const from = fetched.length;
  await page.evaluate(() => {
    window.dispatchEvent(new Event("focus"));
    document.dispatchEvent(new Event("visibilitychange"));
  });
  for (let waited = 0; fetched.length - from < n; waited += 50) {
    if (waited > 10000) fail(`no refresh came (${fetched.length - from} of ${n})`);
    await page.waitForTimeout(50);
  }
  let seen = -1;
  while (seen !== fetched.length) {
    seen = fetched.length;
    await page.waitForTimeout(500);
  }
  return fetched.slice(from);
};
// Serves the fragment for `gone` without its row, as if it was answered elsewhere.
const answeredElsewhere = async (gone) => {
  await page.route("**/needs-you?fragment=1*", async (route) => {
    const res = await route.fetch();
    let body = await res.text();
    const at = body.indexOf(`href="${gone.replaceAll("&", "&amp;")}"`);
    if (at >= 0) {
      const start = body.lastIndexOf("<a ", at);
      const end = body.indexOf("</a>", at) + 4;
      body = body.slice(0, start) + body.slice(end);
    }
    await route.fulfill({ response: res, body });
  });
};

await page.goto(`${base}/needs-you`);
const all = await rows();
check(all.length >= 3, `the demo has at least three things waiting (${all.length})`);

// 1. A later item stays open, words and all: one past the first with a box to write in, and one below it.
let chosen = null;
for (const href of all.slice(1, -1)) {
  await page.goto(`${base}${href}`);
  if (await page.locator(".todo-pane textarea").count()) { chosen = href; break; }
}
check(chosen, "a later item with a box to write in");
const below = all[all.indexOf(chosen) + 1];
await page.goto(`${base}${chosen}`);
check(await open() === chosen, `the chosen item opens: ${await open()}`);
const box = page.locator(".todo-pane textarea").first();
await box.fill("kept across refreshes");
const asked = await comeBack();
check(asked.every((u) => item(u) === item(chosen)), `the refresh asks for the open item: ${asked}`);
check(await open() === chosen, `still the same item after focus and a refresh: ${await open()}`);
check(await page.locator(".todo-pane textarea").first().inputValue() === "kept across refreshes", "the words are still in the box");
await page.evaluate(() => document.activeElement?.blur());
await comeBack();
check(await open() === chosen, `still the same item after a second refresh: ${await open()}`);

// 2. The open item gone: the next one below opens.
await page.goto(`${base}${chosen}`);
await answeredElsewhere(chosen);
await comeBack(2);
check(await open() === below, `the next one below opens (${below}), not ${await open()}`);
check(new URL(page.url()).searchParams.get("item") === item(below), `the address names it: ${page.url()}`);
await page.unroute("**/needs-you?fragment=1*");

// 3. No ?item=: the first one held; gone, the next below, and the list stays the list.
await page.goto(`${base}/needs-you`);
check(await open() === all[0], `the first shows: ${await open()}`);
await answeredElsewhere(all[0]);
await comeBack(2);
check(await open() === all[1], `the next one below opens (${all[1]}), not ${await open()}`);
check(!new URL(page.url()).searchParams.has("item"), `the address is left alone: ${page.url()}`);
check(!(await page.evaluate(() => document.querySelector(".todo")?.classList.contains("has-sel"))), "the list stays the list");
await page.unroute("**/needs-you?fragment=1*");

// 4. Answering moves on once the answer is taken (Nathan, 9 Dec): the post is held, then played as taken or refused.
let release;
let verdict = { ok: true, words: "Answered." };
await page.route("**/_/questions/**", async (route) => {
  if (route.request().method() !== "POST") return route.continue();
  await new Promise((r) => { release = r; });
  return route.fulfill({ status: verdict.ok ? 200 : 422, contentType: "application/json", body: JSON.stringify(verdict) });
});
let asking = null;
for (const href of all.slice(0, -1)) {
  await page.goto(`${base}${href}`);
  if (await page.locator(".todo-pane form.q-answer textarea").count()) { asking = href; break; }
}
check(asking, "an item answered on a question card, with one below it");
const after = all[all.indexOf(asking) + 1];
// The spinner's turn so far, in milliseconds; null when there's none.
const spun = () => page.evaluate(() => {
  const b = document.querySelector(".todo-pane .is-busy");
  const a = b?.getAnimations({ subtree: true }).find((x) => x.animationName === "btn-spin");
  return a ? Number(a.currentTime) : null;
});
await page.locator(".todo-pane form.q-answer textarea").first().fill("go with the smaller one");
await page.keyboard.press("Control+Enter");
await page.waitForTimeout(150);
let turn = await spun();
check(turn !== null, "the pressed button shows a spinner while the answer goes");
check(await page.evaluate(() => document.querySelectorAll(".todo-pane .is-busy").length) === 1, "one spinner, not two");
// Live updates while it's out: the spinner keeps turning, never starts over, and the item stays.
await page.evaluate(() => { window.dispatchEvent(new Event("focus")); document.dispatchEvent(new Event("visibilitychange")); });
for (let i = 0; i < 8; i++) {
  await page.waitForTimeout(120);
  const t = await spun();
  check(t !== null && t > turn, `the spinner went on turning (${turn} then ${t})`);
  turn = t;
}
check(await open() === asking, "still on the item while its answer is out");
await Promise.all([page.waitForURL((u) => u.searchParams.get("item") === item(after)), release()]);
await page.waitForLoadState("load");
check(await open() === after, `the next one below opens once the answer is taken (${after}), not ${await open()}`);
const ready = await page.evaluate(() => {
  const box = document.querySelector(".todo-pane textarea, .todo-pane input[type=text]");
  return !box || document.activeElement === box;
});
check(ready, "its box is ready to type in");
// Refused: the item stays, says why, keeps the words, and Send works again.
verdict = { ok: false, words: "Someone dismissed that question." };
await page.goto(`${base}${asking}`);
await page.locator(".todo-pane form.q-answer textarea").first().fill("kept when refused");
await page.keyboard.press("Control+Enter");
await page.waitForTimeout(150);
release();
await page.waitForTimeout(400);
check(await open() === asking && item(page.url()) === item(asking), `a refused answer stays on its item: ${page.url()}`);
check((await page.locator(".todo-pane .prompt-note").first().textContent()).includes("dismissed"), "it says why");
check(await page.locator(".todo-pane form.q-answer textarea").first().inputValue() === "kept when refused", "the words are still there");
check(await page.evaluate(() => !document.querySelector(".todo-pane .is-busy") && !document.querySelector(".todo-pane form.q-answer button[disabled]:not([data-step-send])")), "Send works again");
await page.unroute("**/_/questions/**");

await browser.close();
console.log("needs-you-place: ok");
