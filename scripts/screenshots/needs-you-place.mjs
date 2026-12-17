// Needs you in a real browser, against `fleetlayer-dashboard demo --frozen` (Nathan, 9 Dec 2026: the page loses his
// place, "absolutely never ever let that happen. With tests"; clicking a row was "incredibly slow and annoying").
// The address is the source of truth: ?item=, ?kind=, ?where=.
//
//   node scripts/screenshots/needs-you-place.mjs [base URL]
//
// 1. A click on a row opens its card with no network request at all; so does a filter.
// 2. A later item chosen, words typed in its box: focus, visibilitychange and a live refresh leave the same item
//    open and the words in the box.
// 3. A live update that adds a row and takes another away keeps the selection.
// 4. The open item gone (answered elsewhere): the next one below it opens, never the first.
// 5. Opened without ?item=: that one gone, the next below opens, and the list stays the list.
// 6. An answer sent with Ctrl+Enter: the pressed button shows one calm spinner until the post comes back, steady
//    through live refreshes (never started over); then the next one opens, its box ready. A refused post keeps the
//    item, says why and keeps the words (Nathan, 9 Dec: he waits to see it went through). With Reduce Motion on and in
//    dark mode, as Nathan has them, it turns at the same speed.
// 7. On a phone, with no filter chosen, what needs the desk is hidden, and the address says so.
// 8. Scrolled down a list taller than the window, an answer sent on a lower item: the next row is chosen and in view,
//    and the list stayed where it was (Nathan, 9 Dec: it went back to the top, the next row out of sight).
// 9. A card taller than the window: the wheel over it scrolls it to its last question; the list and the page don't
//    move (Nathan, 9 Dec: the card moved only once the list had scrolled to its end).
//
// 10. The filter box (Nathan, 10 Dec), with his settings (Reduce Motion, dark): `/` comes to it, words narrow the list
//     at once with no request, the open item stays open while it still matches, Esc clears it.
// 11. Done, with his settings: a switch shows what's done with no request, the filter box finds a done one from
//     Waiting, and a follow-up stays on the one it follows up.
// 12. A page left open across a deploy (the dashboard now serves another build of its styles and script): it reloads
//     itself, but never while words typed in it aren't sent; once they're gone and nothing is focused, it does
//     (Nathan, 10 Dec: the filter bar fell apart in a window opened before the filter box shipped).
// 13. An answer being typed outlives its question (sc-12196: a long answer vanished when its question was withdrawn):
//     it's kept as a draft and comes back after a reload; withdrawn under him (gone from a live update), the card
//     stays with his words, says so, comes back after a reload, and sends them to the session as a message.
// 14. Answered elsewhere, not withdrawn (sc-12965): a card that leaves while he types in it, whose answer is in the Done
//     list, says where he answered it and shows the answer; what he typed here can be copied, and Close clears it.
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

const rows = () => page.evaluate(() => [...document.querySelectorAll("a.todo-row:not([hidden])")].map((a) => a.getAttribute("href")));
const open = () => page.evaluate(() => document.querySelector("a.todo-row[aria-current]")?.getAttribute("href"));
const shown = () => page.evaluate(() => [...document.querySelectorAll(".todo-item:not([hidden])")].map((d) => d.dataset.item));
const item = (href) => new URL(href, base).searchParams.get("item");
const inAddress = () => page.evaluate(() => new URLSearchParams(location.search).get("item"));

// Every request the page makes, to count them.
const requests = [];
page.on("request", (r) => requests.push(`${r.method()} ${r.url()}`));
// Fires what a person coming back fires, and waits for the live view to settle: at least one refresh, then quiet.
const fetched = [];
page.on("response", (r) => { if (r.url().includes("/needs-you?fragment=1")) fetched.push(r.url()); });
const comeBack = async () => {
  const from = fetched.length;
  await page.evaluate(() => {
    window.dispatchEvent(new Event("focus"));
    document.dispatchEvent(new Event("visibilitychange"));
  });
  for (let waited = 0; fetched.length === from; waited += 50) {
    if (waited > 10000) fail("no refresh came");
    await page.waitForTimeout(50);
  }
  let seen = -1;
  while (seen !== fetched.length) {
    seen = fetched.length;
    await page.waitForTimeout(500);
  }
  return fetched.slice(from);
};
// Serves the fragment changed by `edit` (the body in, the body out), as if things changed on the fleet.
const changing = async (edit) => {
  await page.route("**/needs-you?fragment=1*", async (route) => {
    const res = await route.fetch();
    await route.fulfill({ response: res, body: edit(await res.text()) });
  });
};
const withoutRow = (href) => (body) => {
  const at = body.indexOf(`href="${href.replaceAll("&", "&amp;")}"`);
  if (at < 0) return body;
  return body.slice(0, body.lastIndexOf("<a ", at)) + body.slice(body.indexOf("</a>", at) + 4);
};

await page.goto(`${base}/needs-you`, { waitUntil: "networkidle" });
const all = await rows();
check(all.length >= 3, `the demo has at least three things waiting (${all.length})`);

// 1. A click is instant: no request.
let before = requests.length;
await page.locator(`a.todo-row[href="${all[1]}"]`).click();
await page.waitForTimeout(300);
check(requests.length === before, `a click made requests: ${requests.slice(before).join(", ")}`);
check(await open() === all[1] && (await shown()).join() === item(all[1]), `the clicked one's card shows: ${await shown()}`);
check(await inAddress() === item(all[1]), "the address names it");
before = requests.length;
await page.locator('.todo-filters a[data-kind="questions"]').click();
await page.waitForTimeout(300);
check(requests.length === before, `a filter made requests: ${requests.slice(before).join(", ")}`);
check(new URL(page.url()).searchParams.get("kind") === "questions", `the address keeps the filter: ${page.url()}`);
check(await page.evaluate(() => [...document.querySelectorAll("a.todo-row:not([hidden])")].every((r) => r.dataset.kind === "questions")), "only questions show");
await page.locator('.todo-filters a[data-kind="all"]').click();

// 2. A later item with a box stays open, words and all.
let chosen = null;
for (const href of all.slice(1, -1)) {
  await page.locator(`a.todo-row[href="${href}"]`).click();
  if (await page.locator(".todo-item:not([hidden]) textarea").count()) { chosen = href; break; }
}
check(chosen, "a later item with a box to write in");
const below = all[all.indexOf(chosen) + 1];
await page.locator(".todo-item:not([hidden]) textarea").first().fill("kept across refreshes");
const asked = await comeBack();
check(asked.every((u) => item(u) === item(chosen)), `the refresh asks for the open item: ${asked}`);
check(await open() === chosen, `still the same item after focus and a refresh: ${await open()}`);
check(await page.locator(".todo-item:not([hidden]) textarea").first().inputValue() === "kept across refreshes", "the words are still in the box");
await page.evaluate(() => document.activeElement?.blur());

// 3. A row added and another taken away by a live update: the selection stays.
const other = all.find((h) => h !== chosen && h !== below);
await changing((body) => withoutRow(other)(body).replace('<div class="todo-list" role="list">',
  '<div class="todo-list" role="list"><a class="todo-row" role="listitem" href="/needs-you?item=test%2Fnew" data-kind="questions" data-needs=""><span class="todo-text"><span class="todo-title">New one</span></span></a>')
  .replace('<a class="todo-back"', '<div class="todo-item" data-item="test/new" hidden><p>New</p></div><a class="todo-back"'));
await comeBack();
const now = await rows();
check(now.includes("/needs-you?item=test%2Fnew") && !now.includes(other), `the new row came and the old one went: ${now}`);
check(await open() === chosen, `the selection stayed through the update: ${await open()}`);
await page.unroute("**/needs-you?fragment=1*");

// 4. The open item gone: the next one below opens.
await page.goto(`${base}${chosen}`, { waitUntil: "networkidle" });
await changing(withoutRow(chosen));
await comeBack();
check(await open() === below, `the next one below opens (${below}), not ${await open()}`);
check(await inAddress() === item(below), `the address names it: ${page.url()}`);
await page.unroute("**/needs-you?fragment=1*");

// 5. No ?item=: the first one held; gone, the next below, and the list stays the list.
await page.goto(`${base}/needs-you`, { waitUntil: "networkidle" });
check(await open() === all[0], `the first shows: ${await open()}`);
await changing(withoutRow(all[0]));
await comeBack();
check(await open() === all[1], `the next one below opens (${all[1]}), not ${await open()}`);
check(!(await inAddress()), `the address is left alone: ${page.url()}`);
check(!(await page.evaluate(() => document.querySelector(".todo")?.classList.contains("has-sel"))), "the list stays the list");
await page.unroute("**/needs-you?fragment=1*");

// 6. Answering moves on once the answer is taken: the post is held, then played as taken or refused.
let release = () => {};
let posts = 0;
let verdict = { ok: true, words: "Answered." };
await page.route("**/_/questions/**", async (route) => {
  if (route.request().method() !== "POST") return route.continue();
  // The card's typing signal (sc-12196) carries no answer: never held, never counted.
  if (route.request().url().endsWith("/typing")) return route.fulfill({ status: 204 });
  const go = new Promise((r) => { release = r; });
  posts += 1;
  await go;
  return route.fulfill({ status: verdict.ok ? 200 : 422, contentType: "application/json", body: JSON.stringify(verdict) });
});
await page.goto(`${base}/needs-you`, { waitUntil: "networkidle" });
let asking = null;
for (const href of all.slice(0, -1)) {
  await page.locator(`a.todo-row[href="${href}"]`).click();
  if (await page.locator(".todo-item:not([hidden]) form.q-answer textarea").count()) { asking = href; break; }
}
check(asking, "an item answered on a question card, with one below it");
const after = all[all.indexOf(asking) + 1];
// Writes `words` in every box of the open card's form (a form of several questions sends only once each is answered),
// and leaves the focus in the first.
const answerAll = async (words) => {
  const boxes = page.locator(".todo-item:not([hidden]) form.q-answer textarea");
  for (let i = (await boxes.count()) - 1; i >= 0; i--) await boxes.nth(i).fill(words);
};
// Waits until the answer's post is being held, so `release` lets that one go (not the one before it).
const held = async (before) => {
  for (let waited = 0; posts === before; waited += 25) {
    if (waited > 5000) fail("the answer was never sent");
    await page.waitForTimeout(25);
  }
};
// The spinner's turn so far, in milliseconds; null when there's none.
const spun = () => page.evaluate(() => {
  const b = document.querySelector(".todo-item:not([hidden]) .is-busy");
  const a = b?.getAnimations({ subtree: true }).find((x) => x.animationName === "btn-spin");
  return a ? Number(a.currentTime) : null;
});
// How fast it really turns: the angle of the drawn ring, every frame for a second, in turns a second (Nathan, 9 Dec:
// "insanely fast"; the CSS asks for one turn in 1.4 s).
const turnsPerSecond = () => page.evaluate(async () => {
  const b = document.querySelector(".todo-item:not([hidden]) .is-busy");
  const angle = () => {
    const m = getComputedStyle(b, "::after").transform.match(/matrix\(([^,]+),([^,]+)/);
    return m ? Math.atan2(Number(m[2]), Number(m[1])) * 180 / Math.PI : null;
  };
  let prev = angle(), total = 0;
  const start = performance.now();
  await new Promise((done) => {
    const step = () => {
      const a = angle();
      if (a !== null && prev !== null) total += ((a - prev + 540) % 360) - 180;
      prev = a;
      if (performance.now() - start < 1000) requestAnimationFrame(step); else done();
    };
    requestAnimationFrame(step);
  });
  return total / 360 / ((performance.now() - start) / 1000);
});
await answerAll("go with the smaller one");
let sent = posts;
await page.keyboard.press("Control+Enter");
await held(sent);
await page.waitForTimeout(150);
let turn = await spun();
check(turn !== null, "the pressed button shows a spinner while the answer goes");
check(await page.evaluate(() => document.querySelectorAll(".is-busy").length) === 1, "one spinner, not two");
const speed = await turnsPerSecond();
check(speed > 0.5 && speed < 0.9, `the spinner turns calmly, about 0.7 turns a second (${speed.toFixed(2)})`);
// Nathan's own settings: Reduce Motion and dark mode. A blanket reduced-motion rule once made this spinner turn about
// a thousand times a second (10 Dec); reduced motion never applies to spinners.
await page.emulateMedia({ reducedMotion: "reduce", colorScheme: "dark" });
const reduced = await turnsPerSecond();
check(reduced > 0.5 && reduced < 0.9, `with Reduce Motion on, the spinner still turns at about 0.7 turns a second (${reduced.toFixed(2)})`);
await page.emulateMedia({ reducedMotion: "no-preference", colorScheme: "light" });
turn = await spun();
await page.evaluate(() => { window.dispatchEvent(new Event("focus")); document.dispatchEvent(new Event("visibilitychange")); });
for (let i = 0; i < 8; i++) {
  await page.waitForTimeout(120);
  const t = await spun();
  check(t !== null && t > turn, `the spinner went on turning (${turn} then ${t})`);
  turn = t;
}
check(await open() === asking, "still on the item while its answer is out");
release();
await page.waitForTimeout(300);
check(await open() === after, `the next one opens once the answer is taken (${after}), not ${await open()}`);
check(await page.locator(`a.todo-row[href="${asking}"]`).isHidden(), "the answered one leaves the list");
const ready = await page.evaluate(() => {
  const box = document.querySelector(".todo-item:not([hidden]) textarea, .todo-item:not([hidden]) input[type=text]");
  return !box || document.activeElement === box;
});
check(ready, "its box is ready to type in");
// Refused: the item stays, says why, keeps the words, and Send works again.
let refusing = null;
for (const href of all) {
  if (href === asking) continue;
  await page.locator(`a.todo-row[href="${href}"]`).click();
  if (await page.locator(".todo-item:not([hidden]) form.q-answer textarea").count()) { refusing = href; break; }
}
if (refusing) {
  verdict = { ok: false, words: "Someone dismissed that question." };
  await answerAll("kept when refused");
  sent = posts;
  await page.keyboard.press("Control+Enter");
  await held(sent);
  release();
  await page.waitForTimeout(400);
  check(await open() === refusing, `a refused answer stays on its item: ${await open()}`);
  check((await page.locator(".todo-item:not([hidden]) .prompt-note").first().textContent()).includes("dismissed"), "and says why");
  check(await page.locator(".todo-item:not([hidden]) form.q-answer textarea").first().inputValue() === "kept when refused", "the words are still there");
  check(await page.evaluate(() => !document.querySelector(".is-busy")), "the spinner is gone");
}

// 8. A list taller than the window: sending on a lower item keeps the place and shows the next row.
await page.setViewportSize({ width: 1280, height: 420 });
verdict = { ok: true, words: "Answered." };
await page.goto(`${base}/needs-you`, { waitUntil: "networkidle" });
const listed = await rows();
let lower = null;
for (const href of listed.slice(1, -1).reverse()) {
  await page.locator(`a.todo-row[href="${href}"]`).click();
  if (await page.locator(".todo-item:not([hidden]) form.q-answer textarea").count()) { lower = href; break; }
}
check(lower, "a lower item answered on a question card, with one below it");
const next = listed[listed.indexOf(lower) + 1];
const listTop = () => page.evaluate(() => document.querySelector(".todo-list").scrollTop);
await page.evaluate(() => { const l = document.querySelector(".todo-list"); l.scrollTop = l.scrollHeight; });
check(await listTop() > 0, "the list is taller than the window, and scrolls on its own");
await answerAll("lower down");
sent = posts;
await page.keyboard.press("Control+Enter");
await held(sent);
release();
await page.waitForTimeout(400);
await comeBack();
check(await open() === next, `the next row is chosen (${next}), not ${await open()}`);
check(await listTop() > 0, "the list didn't go back to the top");
const seen = await page.evaluate(() => {
  const r = document.querySelector("a.todo-row[aria-current]").getBoundingClientRect();
  const l = document.querySelector(".todo-list").getBoundingClientRect();
  return r.top >= l.top && r.bottom <= l.bottom && r.bottom <= window.innerHeight;
});
check(seen, "the next row is in view");

// 9. A card taller than the window scrolls on its own, to its last question, and the list and the page stay put.
await page.goto(`${base}/needs-you`, { waitUntil: "networkidle" });
let tall = null;
for (const href of await rows()) {
  await page.locator(`a.todo-row[href="${href}"]`).click();
  if (await page.evaluate(() => { const p = document.querySelector(".todo-pane"); return p.scrollHeight > p.clientHeight + 40; })) { tall = href; break; }
}
check(tall, "a card taller than a 420px window");
const listWas = await listTop();
const pane = await page.locator(".todo-pane").boundingBox();
await page.mouse.move(pane.x + pane.width / 2, pane.y + Math.min(pane.height / 2, 150));
for (let i = 0; i < 12; i++) { await page.mouse.wheel(0, 400); await page.waitForTimeout(40); }
await page.waitForTimeout(300);
const end = await page.evaluate(() => {
  const p = document.querySelector(".todo-pane");
  const last = [...p.querySelectorAll(".todo-item:not([hidden]) textarea, .todo-item:not([hidden]) button")].pop();
  const r = last.getBoundingClientRect();
  return { bottom: p.scrollTop + p.clientHeight >= p.scrollHeight - 2, seen: r.bottom <= window.innerHeight && r.top >= 0, y: window.scrollY };
});
check(end.bottom, "the wheel over the card scrolls it to its end");
check(end.seen, "its last question and buttons are in view");
check(await listTop() === listWas, "the list didn't move");
check(end.y === 0, `the page itself didn't scroll (${end.y})`);
await page.unroute("**/_/questions/**");

// 10. The filter box, with Nathan's settings (Reduce Motion, dark): `/` comes to it, words narrow the list at once with
// no request, the open item stays open while it still matches, and Esc clears it.
await page.emulateMedia({ reducedMotion: "reduce", colorScheme: "dark" });
await page.goto(`${base}/needs-you`, { waitUntil: "networkidle" });
const everyRow = await rows();
check(everyRow.length > 2, "a few items to filter");
// A word of the second row's that some other row doesn't have.
const words = await page.evaluate(() => [...document.querySelectorAll("a.todo-row")].map((r) => r.dataset.find));
const pick = words[1].split(" ").find((w) => w.length > 3 && words.some((x) => !x.includes(w)));
check(pick, `a word that narrows the list (${words[1]})`);
await page.locator(`a.todo-row[href="${everyRow[1]}"]`).click();
let filterAsked = 0;
// Only what asks the dashboard for data (a page, a fetch): a font or an icon the narrowed list first shows can load
// now (JetBrains Mono once a session ID in mono is the first mono text, since #376 took the "/" chip away).
const count = (r) => {
  if (["document", "fetch", "xhr"].includes(r.resourceType()) && !r.url().includes("fragment=1")) filterAsked += 1;
};
page.on("request", count);
await page.evaluate(() => document.activeElement?.blur());
await page.keyboard.press("/");
check(await page.evaluate(() => document.activeElement?.matches(".todo-find input")), "/ comes to the filter box");
await page.keyboard.type(pick);
const narrowed = await rows();
check(narrowed.length < everyRow.length && narrowed.includes(everyRow[1]), `the list narrows to what has "${pick}" (${narrowed.length} of ${everyRow.length})`);
check(await open() === everyRow[1], "the open item stays open while it still matches");
check(new URL(page.url()).searchParams.get("q") === pick, "the address says what's filtered");
await page.keyboard.type(" zzqqxx");
check((await rows()).length === 0, "words nothing has leave the list empty");
check(await page.locator(".todo-none").innerText() === "Nothing matches", "and it says so");
await page.keyboard.press("Escape");
check((await rows()).length === everyRow.length, "Esc clears the filter");
check(new URL(page.url()).searchParams.get("q") === null, "and the address");
check(filterAsked === 0, `filtering made no request (${filterAsked})`);
page.off("request", count);

// 11. Done (Nathan, 10 Dec: answered ones "can't just be completely hidden forever"), still with his settings: the
// switch shows what's done with no request, the filter box finds a done one from Waiting, and a follow-up stays on it.
const doneRows = () => page.evaluate(() => [...document.querySelectorAll('a.todo-row[data-view="done"]:not([hidden])')].map((a) => a.getAttribute("href")));
check((await doneRows()).length === 0, "Waiting shows nothing done");
page.on("request", count);
await page.locator('.todo-filters a[data-view="done"]').click();
const doneList = await doneRows();
check(doneList.length > 1 && (await rows()).length === doneList.length, `Done shows only what's done (${doneList.length})`);
check(await open() === doneList[0], "the newest done one opens");
check(/Answered|Approved|Done|Dismissed/.test(await page.locator(".todo-item:not([hidden]) .todo-done-when").innerText()), "its card says what he did and when");
check(await page.locator('.todo-filters nav[aria-label="Where you are"]').isHidden(), "where you are says nothing about what's done");
check(filterAsked === 0, `switching made no request (${filterAsked})`);
page.off("request", count);
const doneWord = await page.evaluate(() => {
  const r = [...document.querySelectorAll('a.todo-row[data-view="done"]')].pop();
  return r.dataset.find.split(" ").find((w) => w.length > 5 && ![...document.querySelectorAll('a.todo-row:not([data-view="done"])')].some((x) => x.dataset.find.includes(w)));
});
await page.locator('.todo-filters a[data-view="waiting"]').click();
await page.locator(".todo-find input").fill(doneWord);
check((await doneRows()).length >= 1 && (await rows()).length === (await doneRows()).length, `the filter box finds a done one from Waiting ("${doneWord}")`);
await page.locator(".todo-find input").fill("");
await page.locator(".todo-find input").press("Escape");
await page.locator('.todo-filters a[data-view="done"]').click();
const following = await open();
await page.locator(".todo-item:not([hidden]) form.todo-say textarea").fill("one more thing");
await page.keyboard.press("Control+Enter");
await page.waitForFunction(() => document.querySelector(".todo-item:not([hidden]) .todo-say-note")?.textContent.startsWith("Sent"));
check(await open() === following, "a follow-up stays on the one it follows up");
await page.emulateMedia({ reducedMotion: "no-preference", colorScheme: "light" });

// 7. A phone hides what needs the desk unless chosen otherwise, and says so in the address.
const phone = await browser.newPage({ viewport: { width: 390, height: 844 } });
phone.on("pageerror", (e) => fail(`a script error on the phone page: ${e.message}`));
await phone.goto(`${base}/needs-you`, { waitUntil: "networkidle" });
check(new URL(phone.url()).searchParams.get("where") === "away", `the phone's address says away from the desk: ${phone.url()}`);
const desk = await phone.evaluate(() => [...document.querySelectorAll("a.todo-row:not([hidden])")].some((r) => /\b(desk|touch-id|browser)\b/.test(r.dataset.needs)));
check(!desk, "nothing that needs the desk shows on the phone");
await phone.close();

// 12. A deploy while the page is open.
{
  const stale = await browser.newPage({ viewport: { width: 1024, height: 768 } });
  stale.on("pageerror", (e) => fail(`a script error on the stale page: ${e.message}`));
  await stale.goto(`${base}/needs-you`, { waitUntil: "networkidle" });
  check(Boolean(await stale.evaluate(() => document.body.dataset.assets)), "the page names the build it loaded");
  await stale.route("**/needs-you?fragment=1*", async (route) => {
    const res = await route.fetch();
    await route.fulfill({ response: res, headers: { ...res.headers(), "x-fleetlayer-assets": "a-newer-build" } });
  });
  await stale.evaluate(() => { window.sameDocument = true; });
  const box = stale.locator(".todo-item:not([hidden]) textarea").first();
  await box.fill("half an answer");
  await stale.evaluate(() => { window.dispatchEvent(new Event("focus")); });
  await stale.waitForTimeout(4500);
  check(await stale.evaluate(() => window.sameDocument === true), "the page waited: words typed and not sent");
  await box.fill("");
  await stale.evaluate(() => document.activeElement && document.activeElement.blur());
  await stale.waitForFunction(() => window.sameDocument !== true, null, { timeout: 8000 })
    .catch(() => fail("the stale page didn't reload once it was quiet"));
  await stale.close();
}

// 13. A question withdrawn while he types.
{
  const w = await browser.newPage({ viewport: { width: 1440, height: 900 }, colorScheme: "dark", reducedMotion: "reduce" });
  w.on("pageerror", (e) => fail(`a script error on the drafts page: ${e.message}`));
  await w.goto(`${base}/needs-you?kind=questions`, { waitUntil: "networkidle" });
  const href = await w.evaluate(() => [...document.querySelectorAll("a.todo-row:not([hidden])")].find((r) => {
    const card = document.querySelector(`.todo-item[data-item="${CSS.escape(new URL(r.href).searchParams.get("item"))}"] .q-form textarea`);
    return card;
  })?.getAttribute("href"));
  check(Boolean(href), "a question with a box for his own words");
  await w.goto(new URL(href, base).href, { waitUntil: "networkidle" });
  const box = w.locator(".todo-item:not([hidden]) .q-form textarea").first();
  const words = "A long answer with feedback, the kind that takes a while to write.";
  await box.fill(words);
  const form = await w.evaluate(() => document.querySelector(".todo-item:not([hidden]) .q-form").dataset.form);
  check(await w.evaluate((f) => (localStorage.getItem(`fleetlayer-draft:q:${f}`) || "").includes("long answer"), form), "the answer is kept as a draft while he types");
  await w.reload({ waitUntil: "networkidle" });
  check(await w.locator(".todo-item:not([hidden]) .q-form textarea").first().inputValue() === words, "the draft is back after a reload");
  // Withdrawn: the next live update hasn't the question.
  const esc = form.replaceAll("&", "&amp;");
  await w.route("**/needs-you?fragment=1*", async (route) => {
    const res = await route.fetch();
    let body = await res.text();
    const at = body.indexOf(`data-form="${esc}"`);
    if (at >= 0) body = body.slice(0, body.lastIndexOf("<section", at)) + body.slice(body.indexOf("</section>", at) + 10);
    await route.fulfill({ response: res, body });
  });
  await w.locator(".todo-item:not([hidden]) .q-form textarea").first().blur();
  const answered = w.waitForResponse((r) => r.url().includes("/needs-you?fragment=1"));
  await w.evaluate(() => { window.dispatchEvent(new Event("focus")); document.dispatchEvent(new Event("visibilitychange")); });
  await answered;
  await w.waitForTimeout(500);
  const kept = w.locator(".q-form.is-withdrawn");
  check(await kept.count() === 1, "the withdrawn question's card stays");
  check(await kept.locator("textarea").first().inputValue() === words, "with his words in it");
  check(/withdrew this question/.test(await kept.locator(".q-withdrawn-note").innerText()), "and says it was withdrawn");
  check(await kept.locator('button[type="submit"]').count() === 0, "its own Send and Dismiss are gone");
  // A reload (the question still gone): the card is back, withdrawn, with his words.
  await w.route(/\/needs-you(\?|$)/, async (route) => {
    const res = await route.fetch();
    let body = await res.text();
    const at = body.indexOf(`data-form="${esc}"`);
    if (at >= 0) body = body.slice(0, body.lastIndexOf("<section", at)) + body.slice(body.indexOf("</section>", at) + 10);
    await route.fulfill({ response: res, body });
  });
  await w.reload({ waitUntil: "networkidle" });
  check(await kept.count() === 1, "the withdrawn card is back after a reload");
  check(await kept.locator("textarea").first().inputValue() === words, "with his words");
  check(/withdrew this question/.test(await kept.locator(".q-withdrawn-note").innerText()), "still saying it was withdrawn");
  let sent = null;
  await w.route("**/_/sessions/*/*/say", async (route) => {
    sent = new URLSearchParams(route.request().postData() || "").get("text");
    await route.fulfill({ status: 200, contentType: "application/json", body: '{"ok":true}' });
  });
  await kept.locator("[data-w-send]").click();
  await w.waitForFunction(() => (document.querySelector(".q-form.is-withdrawn .q-withdrawn-note")?.textContent || "").startsWith("Sent to "));
  check((sent || "").includes(words), `his words went to the session as a message: ${sent}`);
  check(await w.evaluate((f) => localStorage.getItem(`fleetlayer-draft:q:${f}`) === null, form), "and the draft is cleared");
  await w.close();
}

// 14. Answered elsewhere while he types here.
{
  const w = await browser.newPage({ viewport: { width: 1440, height: 900 }, colorScheme: "dark", reducedMotion: "reduce" });
  w.on("pageerror", (e) => fail(`a script error on the answered page: ${e.message}`));
  await w.goto(`${base}/needs-you?kind=questions`, { waitUntil: "networkidle" });
  const href = await w.evaluate(() => [...document.querySelectorAll("a.todo-row:not([hidden])")].find((r) =>
    document.querySelector(`.todo-item[data-item="${CSS.escape(new URL(r.href).searchParams.get("item"))}"] .q-form textarea`))?.getAttribute("href"));
  check(Boolean(href), "a question with a box for his own words");
  await w.goto(new URL(href, base).href, { waitUntil: "networkidle" });
  const words = "Typed here before the phone's answer arrived.";
  await w.locator(".todo-item:not([hidden]) .q-form textarea").first().fill(words);
  const form = await w.evaluate(() => document.querySelector(".todo-item:not([hidden]) .q-form").dataset.form);
  const esc = form.replaceAll("&", "&amp;");
  // The demo's phone answer (Done's "Which region goes first?") stands in for this question's: the next view hasn't
  // the question, and its Done list names this card.
  check(await w.locator('.todo-item[data-done-of="workers/a1/q_7k2m"]').count() === 1, "the demo's phone answer names its card");
  await w.route("**/needs-you?fragment=1*", async (route) => {
    const res = await route.fetch();
    let body = await res.text();
    const at = body.indexOf(`data-form="${esc}"`);
    if (at >= 0) body = body.slice(0, body.lastIndexOf("<section", at)) + body.slice(body.indexOf("</section>", at) + 10);
    await route.fulfill({ response: res, body: body.replace('data-done-of="workers/a1/q_7k2m"', `data-done-of="${esc}"`) });
  });
  await w.locator(".todo-item:not([hidden]) .q-form textarea").first().blur();
  const refreshed = w.waitForResponse((r) => r.url().includes("/needs-you?fragment=1"));
  await w.evaluate(() => { window.dispatchEvent(new Event("focus")); document.dispatchEvent(new Event("visibilitychange")); });
  await refreshed;
  const card = w.locator(".q-form.is-answered");
  await card.waitFor({ timeout: 5000 }).catch(() => fail("the card that left didn't say it was answered"));
  check(await w.locator(".q-form.is-withdrawn").count() === 0, "it isn't called withdrawn");
  check(await card.locator(".q-withdrawn-note").innerText() === "You answered this from your phone.", "it says where he answered it");
  check(await card.locator(".q-withdrawn-note.is-ok").count() === 1, "as good news");
  check(/roll out to first\?[\s\S]*eu-west[\s\S]*least traffic/.test(await card.locator(".q-answered").innerText()), "with the question, the choice and the words as Done has them");
  check(await card.locator("form, textarea").count() === 0, "and nothing left to send");
  check(await w.evaluate((f) => localStorage.getItem(`fleetlayer-draft:q:${f}`) === null, form), "its draft is cleared");
  await w.context().grantPermissions(["clipboard-read", "clipboard-write"]);
  await card.locator("[data-w-copy]").click();
  check((await w.evaluate(() => navigator.clipboard.readText())).includes(words), "what he typed here can be copied");
  // It stays through the next view, then Close takes it away.
  const again = w.waitForResponse((r) => r.url().includes("/needs-you?fragment=1"));
  await w.evaluate(() => { window.dispatchEvent(new Event("focus")); document.dispatchEvent(new Event("visibilitychange")); });
  await again;
  await w.waitForTimeout(300);
  check(await card.count() === 1, "the answered card stays through the next view");
  await card.locator("[data-w-discard]").click();
  check(await card.count() === 0, "Close takes it away");
  await w.close();
}

await browser.close();
console.log("needs-you-place: ok");
