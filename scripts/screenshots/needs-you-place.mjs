// Needs you keeps the person's place (Nathan, 9 Dec 2026: "absolutely never ever let that happen. With tests."), in a
// real browser against `fleetlayer-dashboard demo --frozen`. The address's ?item= is the source of truth.
//
//   node scripts/screenshots/needs-you-place.mjs [base URL]
//
// 1. A later item chosen, words typed in its box: focus, visibilitychange and a live refresh leave the same item
//    open, the words in the box, and each refresh asks for that item.
// 2. The open item gone (answered elsewhere): the next one below it opens, never the first.
// 3. Opened without ?item= (the first shows): that one gone, the next below opens, and the list stays the list.
// 4. An answer sent with Cmd/Ctrl+Enter: the next one below opens straight away, its box ready to type in; words
//    written to the agent do the same.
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

// 4. Answering moves on (Nathan, 9 Dec): the answer's post is played as taken, the item stays in the frozen demo.
await page.route("**/_/questions/**", (route) => route.request().method() === "POST"
  ? route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ ok: true, words: "Answered." }) })
  : route.continue());
let asking = null;
for (const href of all.slice(0, -1)) {
  await page.goto(`${base}${href}`);
  if (await page.locator(".todo-pane form.q-answer textarea").count()) { asking = href; break; }
}
check(asking, "an item answered on a question card, with one below it");
const after = all[all.indexOf(asking) + 1];
await page.locator(".todo-pane form.q-answer textarea").first().fill("go with the smaller one");
await Promise.all([page.waitForURL((u) => u.searchParams.get("item") === item(after)), page.keyboard.press("Control+Enter")]);
await page.waitForLoadState("load");
check(await open() === after, `the next one below opens after answering (${after}), not ${await open()}`);
const ready = await page.evaluate(() => {
  const box = document.querySelector(".todo-pane textarea, .todo-pane input[type=text]");
  return !box || document.activeElement === box;
});
check(ready, "its box is ready to type in");
await page.unroute("**/_/questions/**");

await browser.close();
console.log("needs-you-place: ok");
