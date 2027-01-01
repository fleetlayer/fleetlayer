// Screenshots of the dashboard's main pages for VisualCI: `fleetlayer-dashboard demo --frozen` serves a made-up fleet
// on a fixed clock, so two runs of the same commit are identical and a changed pixel means changed code.
//
//   node scripts/screenshots/take.mjs [base URL] [out dir] [browser-keys | fleet-one | fleet-none | fleet-unread | fleet-quiet | fleet-capped |
//     fleet-choose | fleet-choose-many]
//
// With `browser-keys`, against `demo --frozen --browser-keys`: a hosted plane's dashboard as its owner sees it, the page
// that pairs a browser and the view-only pages signed in with a browser key (sc-9994).
//
// With `fleet-one` or `fleet-none`, against `demo --frozen --fleet one|none`: the dashboard a newcomer first sees, with
// one computer and no sessions, or no computer yet (sc-11014), as first-one-<page> and first-none-<page>.
//
// Writes <out>/<page>-<theme>-<width>.png. Chromium only. PLAYWRIGHT_MODULE and CHROMIUM_PATH point it at another
// Playwright build or browser (a laptop's), for trying it outside CI.
import { mkdirSync, writeFileSync } from "node:fs";

const base = process.argv[2] ?? "http://127.0.0.1:7690";
const out = process.argv[3] ?? "screenshots";
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? "playwright");
const mode = process.argv[4] ?? "";
const browserKeys = mode === "browser-keys";
const firstRun = mode.startsWith("fleet-");

const fleetPages = [
  ["overview", "/"],
  ["sessions", "/sessions"],
  // Sessions' Models tab, and Change settings open with the sessions on Opus ticked (Nathan's round 1 choice, 8 Dec).
  ["sessions-models", "/sessions?tab=models"],
  ["sessions-settings", "/sessions?settings=1&model=opus"],
  // New session (sc-9591): the machine with the most room chosen, and a full one with its warning.
  ["session-new", "/sessions/new"],
  ["session-new-full", "/sessions/new?node=laptop"],
  ["managers", "/managers"],
  ["session", "/sessions/workers/d1f0"],
  // The same page with its Share pane open (sc-9063).
  ["session-share", "/sessions/workers/d1f0?share=1"],
  // People: the invite form, its Role a segmented control (sc-11058).
  ["people", "/people"],
  // Prompts answered on the page (sc-9814): a permission with its menu, and a form of two questions.
  ["session-prompt", "/sessions/workers/33c7"],
  ["session-question", "/sessions/workers/a7c2"],
  // Needs you (sc-11407): everything waiting on the person in one list, the first open beside it; a request opened.
  ["needs-you", "/needs-you"],
  ["needs-you-approval", "/needs-you?item=approval%2Fap_7d21"],
  ["needs-you-reveal", "/needs-you?item=approval%2Fap_3b90"],
  // What's done (sc-11953): the newest open, a question with his choice and his own words.
  ["needs-you-done", "/needs-you?view=done"],
  // A sealed one: its kind and its session's short ID, nothing of its words.
  ["needs-you-done-sealed", "/needs-you?view=done&item=done%2Fd_5n0v"],
  ["session-asked", "/sessions/workers/44aa"],
  ["machines", "/machines"],
  ["events", "/events"],
  ["access", "/access"],
  ["sync", "/sync"],
  ["capacity", "/capacity"],
  // The Leases page's mail filters (sc-10266): in place, not yet, waiting for approval, and one not applied.
  ["leases", "/leases?kind=mail-filter"],
  ["usage", "/usage"],
  ["guests", "/guests"],
  // The same page with a guest's notes unfolded: the outside-data box (sc-9358).
  ["guests-notes", "/guests?notes=guest-harbor"],
  ["outside-agents", "/outside-agents"],
  // An agent's answers open, with Clear answers.
  ["outside-agents-inbox", "/outside-agents?inbox=kiwi%40muse"],
  ["architecture", "/architecture"],
];
// The first run: every page a newcomer reaches from the sidebar's first items, empty.
const firstPages = {
  "fleet-one": [
    ["first-one-overview", "/"],
    ["first-one-sessions", "/sessions"],
    ["first-one-session-new", "/sessions/new"],
    ["first-one-machines", "/machines"],
    ["first-one-needs-you", "/needs-you"],
  ],
  // The whole fleet with nothing waiting on its person (sc-11015): the overview's headline says so, and Needs you
  // isn't there.
  "fleet-quiet": [["quiet-overview", "/"]],
  // A machine whose questions can't be read, nothing waiting (sc-12174): the line naming it, and grey squares.
  "fleet-unread": [["needs-you-unreadable", "/needs-you"]],
  // Every subscription spent, and the overflow account closed by its daily cap (sc-12809). Sessions stopped at their
  // usage limit: when usage is back on Overview and Sessions, and how many wait on the cap's item (sc-12808).
  "fleet-capped": [
    ["usage-cap-closed", "/usage"],
    ["usage-wait-overview", "/"],
    ["usage-wait-sessions", "/sessions"],
    ["usage-limited-by-state", "/sessions?by=status"],
    ["usage-wait-cap", "/needs-you?item=approval%2Fap_cap1"],
  ],
  // Every subscription spent on a fleet that chooses which sessions its overflow account carries on: Needs you lists
  // the sessions to tick (sc-13059), three of them, or seventeen a machine to a line, with Show all closed and open.
  "fleet-choose": [["usage-choose", "/needs-you?item=limits%2Fclaude"]],
  "fleet-choose-many": [
    ["usage-choose-many", "/needs-you?item=limits%2Fclaude"],
    ["usage-choose-many-all", "/needs-you?item=limits%2Fclaude", ".todo-item:not([hidden]) details.todo-limits-all > summary"],
  ],
  "fleet-none": [
    ["first-none-overview", "/"],
    ["first-none-sessions", "/sessions"],
    ["first-none-machines", "/machines"],
    ["first-none-outside-agents", "/outside-agents"],
  ],
};
const pages = firstRun
  ? firstPages[mode]
  : browserKeys
  ? [
      ["browser-keys-pair", "/_/browser"],
      ["browser-keys-overview", "/"],
      ["browser-keys-session", "/sessions/workers/d1f0"],
    ]
  : fleetPages;
// Each Architecture layout on its own, as its export draws it (architecture/<layout>-<theme>-1440): the gallery's
// Architecture tab.
const layouts = ["cloud", "columns", "zones", "radial", "access", "secrets", "network"];
const widths = [
  [1440, 900],
  [390, 844],
];

// A session's page as a reader sees it in the window, at the newest message: its head stays at the top (under the
// phone's bar) with Details at its right, and the message box stays at the bottom, all the way to the end of the
// conversation (sc-9814). Checked halfway down and at the end, and the end is shot: a break fails the run. On a page
// with questions, every question is a card at the end of the conversation, reached by scrolling, never pinned over it,
// and the page ends where its content does (Nathan, 8 Dec 2026: a question stuck over the chat, a second one out of
// reach, and the page scrolling into empty space below everything).
async function sessionWindow(page, theme, width, path = "/sessions/workers/d1f0", name = "session-end") {
  await page.goto(base + path, { waitUntil: "networkidle" });
  await page.evaluate(() => document.fonts.ready);
  // A session's page is sent before its conversation, which its script reads (sc-12016): shot once it's in.
  await page.waitForFunction(() => !document.querySelector(".chat-loading"));
  for (const at of ["middle", "end"]) {
    const got = await page.evaluate((at) => {
      const doc = document.documentElement;
      window.scrollTo(0, at === "end" ? doc.scrollHeight : (doc.scrollHeight - innerHeight) / 2);
      const box = (s) => document.querySelector(s).getBoundingClientRect();
      const bar = document.querySelector(".mobilebar");
      return {
        scrolled: Math.round(scrollY),
        end: doc.scrollHeight - innerHeight,
        top: Math.round(box(".session-top").top),
        under: bar && getComputedStyle(bar).display !== "none" ? Math.round(bar.getBoundingClientRect().bottom) : 0,
        detailsRight: Math.round(box(".session-details > summary").right),
        headRight: Math.round(box(".session-top").right),
        footBottom: Math.round(box(".chat-foot").bottom),
        footTop: Math.round(box(".chat-foot").top),
        window: innerHeight,
        past: Math.round(doc.scrollHeight - (document.body.getBoundingClientRect().bottom + scrollY)),
        cards: [...document.querySelectorAll(".q-form, #chat-prompt:not(:empty)")].map((c) => ({
          inFlow: Boolean(c.closest(".chat-scroll")),
          bottom: Math.round(c.getBoundingClientRect().bottom),
        })),
      };
    }, at);
    const broken = [];
    if (name === "session-end" && got.end < 200) broken.push(`the conversation is too short to scroll (${got.end}px)`);
    if (got.top !== got.under) broken.push(`the head is at ${got.top}px, not ${got.under}px`);
    if (got.headRight - got.detailsRight > 32) broken.push(`Details ends ${got.headRight - got.detailsRight}px left of the head's right`);
    if (Math.abs(got.footBottom - got.window) > 1) broken.push(`the message box ends at ${got.footBottom}px, not the window's ${got.window}px`);
    if (got.past > 1) broken.push(`the page goes on ${got.past}px past its content`);
    got.cards.forEach((c, i) => {
      if (!c.inFlow) broken.push(`card ${i + 1} isn't in the conversation's flow`);
    });
    const last = got.cards.at(-1);
    if (at === "end" && last && last.bottom > got.footTop + 1) broken.push(`the last card ends at ${last.bottom}px, under the message box at ${got.footTop}px`);
    if (broken.length) throw new Error(`session page, ${theme} ${width}px, scrolled to the ${at}: ${broken.join("; ")}`);
  }
  await stillSquares(page);
  await page.screenshot({ path: `${out}/${name}-${theme}-${width}.png`, animations: "disabled", caret: "hide" });
}

// Fleetlayer's select open (web/select.js, sc-11036): New session's Machine list, the chosen machine ticked and the
// pointer on the next one, so the list, its tick and its hover row are in VisualCI too. Shot at 1440 around the field and
// its list. Options are picked by role: Playwright's selectOption can't reach the drawn list.
/** Wait until `locator`'s box is the same for five frames running (at most 5 seconds), so a shot clipped to it is taken
 * after whatever lays out late around it. */
async function stillBox(page, locator) {
  let last = "";
  let same = 0;
  for (let i = 0; i < 300 && same < 5; i++) {
    const b = await locator.boundingBox();
    const key = b ? `${b.x},${b.y},${b.width},${b.height}` : "";
    same = key && key === last ? same + 1 : 0;
    last = key;
    await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => r())));
  }
}

/** Wait until the page's DOM has gone 300ms without a change (at most 5 seconds): the dashboard's live updates land
 * after networkidle and move what's below them. */
async function quiet(page) {
  await page.evaluate(
    () =>
      new Promise((done) => {
        let timer;
        const end = () => {
          observer.disconnect();
          clearTimeout(cap);
          done();
        };
        const observer = new MutationObserver(() => {
          clearTimeout(timer);
          timer = setTimeout(end, 300);
        });
        observer.observe(document.body, { subtree: true, childList: true, attributes: true, characterData: true });
        timer = setTimeout(end, 300);
        const cap = setTimeout(end, 5000);
      }),
  );
}

/** Back to the top and two frames for the scroll to land, after the page has gone quiet: a full-page shot taken while
 * the page is scrolled puts the sticky nav and session header in the middle of the content (the craftsman, build
 * 2568's session-question-light-390, scrolled 110px). */
// The working line's squares, still at one moment of their light passing (the second lit, the first fading, the third
// coming up), the same every run: animations "disabled" would put them back at their first frame, all three faint, which
// reads as switched off (the craftsman, 10 Dec). Set through the CSSOM: the policy refuses an inline style sheet.
async function stillSquares(page) {
  await page.evaluate(() => {
    for (const sq of document.querySelectorAll(".working-sq")) {
      [0.7, 1, 0.5].forEach((o, i) => {
        const dot = sq.children[i];
        // Important, as the Reduce Motion rule restates the squares' animation with !important.
        if (dot) { dot.style.setProperty("animation", "none", "important"); dot.style.setProperty("opacity", String(o), "important"); }
      });
    }
  });
}

async function atTop(page) {
  await quiet(page);
  await stillSquares(page);
  await page.evaluate(() => window.scrollTo(0, 0));
  await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(() => r()))));
}

/** An element shot taken until two captures in a row are identical (at most five tries), then written to `path`: what
 * a live page moves between Playwright's measuring and capturing doesn't end up in VisualCI. */
async function steadyShot(locator, path) {
  const opts = { animations: "disabled", caret: "hide" };
  let last = await locator.screenshot(opts);
  for (let i = 0; i < 4; i++) {
    const next = await locator.screenshot(opts);
    if (next.equals(last)) break;
    last = next;
  }
  writeFileSync(path, last);
}

// The overflow account's card with Change cap open (sc-12809): the amount, Save, and Turn the cap off.
async function capEdit(page, theme, width) {
  await page.goto(base + "/usage", { waitUntil: "networkidle" });
  await page.evaluate(() => document.fonts.ready);
  const card = page.locator("section.overflow-card");
  await page.locator("#cap-edit > summary").click();
  await card.scrollIntoViewIfNeeded();
  await quiet(page);
  await stillBox(page, card);
  await steadyShot(card, `${out}/usage-cap-edit-${theme}-${width}.png`);
}

async function selectOpen(page, theme) {
  await page.goto(base + "/sessions/new", { waitUntil: "networkidle" });
  await page.evaluate(() => document.fonts.ready);
  const field = page.getByRole("combobox", { name: "Machine" });
  await field.click();
  const list = page.getByRole("listbox", { name: "Machine" });
  await list.waitFor();
  const options = list.getByRole("option");
  if ((await options.count()) < 2) throw new Error("New session's Machine list has fewer than two machines to show");
  const chosen = await list.getByRole("option", { selected: true }).count();
  if (chosen !== 1) throw new Error(`New session's Machine list ticks ${chosen} machines, not one`);
  await options.nth(1).hover();
  // Past the list's 140ms entrance, with animations off.
  await page.waitForTimeout(200);
  const a = await field.boundingBox();
  const b = await list.boundingBox();
  const x = Math.max(0, Math.min(a.x, b.x) - 24);
  const y = Math.max(0, a.y - 24);
  await page.screenshot({
    path: `${out}/session-new-select-open-${theme}-1440.png`,
    clip: { x, y, width: Math.max(a.x + a.width, b.x + b.width) + 24 - x, height: b.y + b.height + 24 - y },
    animations: "disabled",
    caret: "hide",
  });
  await page.keyboard.press("Escape");
}

// A lone step with words typed in its box (sc-10984; the box is always there, Nathan 9 Dec): Send must be on once
// there are words, and lead; the step's card is shot on its own, at the phone's width.
async function stepNote(page, theme, width) {
  // Needs you opens one entry at a time: walk its rows to the first lone step.
  await page.goto(base + "/needs-you", { waitUntil: "networkidle" });
  const rows = await page.evaluate(() => [...document.querySelectorAll("a.todo-row")].map((a) => a.getAttribute("href")));
  let found = false;
  for (const href of rows) {
    await page.goto(base + href, { waitUntil: "networkidle" });
    if (await page.locator(".todo-item:not([hidden]) form[data-one-click]").count()) { found = true; break; }
  }
  if (!found) throw new Error(`step note, ${theme} ${width}px: no lone step on /needs-you`);
  await page.evaluate(() => document.fonts.ready);
  const card = page.locator(".todo-item:not([hidden]) section.q-form", { has: page.locator("form[data-one-click]") }).first();
  await card.locator("textarea").fill("The hosting console is down for maintenance until noon.");
  // With words typed, the box's arrow shows and sends them; Done stays the primary button.
  if (!(await card.locator("[data-step-send]").isVisible()) || !(await card.locator("[data-step-send]").isEnabled())) throw new Error(`step note, ${theme} ${width}px: the box's Send arrow isn't there with words typed`);
  if (!(await card.locator("[data-step-done]").evaluate((b) => b.classList.contains("btn-primary")))) throw new Error(`step note, ${theme} ${width}px: Done should stay the primary button`);
  await page.evaluate(() => document.activeElement?.blur());
  await card.screenshot({ path: `${out}/questions-step-note-${theme}-${width}.png`, animations: "disabled", caret: "hide" });
  // Done while it sends (disabled, is-busy): only the spinner, never "Done" showing through it, and not faded
  // (Nathan, 11 Dec 2026).
  const busy = await card.locator("[data-step-done]").evaluate((b) => {
    b.disabled = true;
    b.classList.add("is-busy");
    const s = getComputedStyle(b);
    const got = { color: s.color, opacity: s.opacity };
    b.classList.remove("is-busy");
    b.disabled = false;
    return got;
  });
  if (!/rgba\(0, 0, 0, 0\)|transparent/.test(busy.color)) throw new Error(`step note, ${theme} ${width}px: a busy Done still shows its label (${busy.color})`);
  if (busy.opacity !== "1") throw new Error(`step note, ${theme} ${width}px: a busy Done is faded (opacity ${busy.opacity})`);
}

// A prompt answered on the page (sc-12723): the form goes and the card says what was chosen, never a form left with
// its buttons off. The chat's updates are held so the card isn't swapped mid-shot.
async function promptAnswered(page, theme, width) {
  await page.route((u) => u.search.includes("after="), () => {});
  await page.goto(base + "/sessions/workers/33c7", { waitUntil: "load" });
  await page.evaluate(() => document.fonts.ready);
  const card = page.locator("#chat-prompt");
  const option = card.locator("form button").first();
  await option.waitFor();
  const chose = (await option.textContent()).trim();
  await option.click();
  await page.waitForFunction(() => (document.querySelector("#chat-prompt .prompt-note")?.textContent ?? "").startsWith("You answered"), null, { timeout: 10000 });
  if (await card.locator("form").count()) throw new Error(`prompt answered, ${theme} ${width}px: the form is still on the card`);
  const said = (await card.locator(".prompt-note").textContent()).trim();
  if (said !== `You answered: ${chose}`) throw new Error(`prompt answered, ${theme} ${width}px: the card says "${said}"`);
  await page.evaluate(() => document.activeElement?.blur());
  await card.screenshot({ path: `${out}/session-prompt-answered-${theme}-${width}.png`, animations: "disabled", caret: "hide" });
  await page.unrouteAll({ behavior: "ignoreErrors" });
}

// A question answered on his phone while its card is open here (sc-12965): the card says where, and what he answered.
// The demo can't answer from a phone, so the next live update leaves the question out and adds its Done row.
async function answeredElsewhere(page, theme, width, dir = "") {
  await page.goto(base + "/needs-you?kind=questions&where=anywhere", { waitUntil: "networkidle" });
  const rows = await page.evaluate(() => [...document.querySelectorAll("a.todo-row:not([hidden])")].map((a) => a.getAttribute("href")));
  let found = false;
  for (const href of rows) {
    await page.goto(base + href, { waitUntil: "networkidle" });
    if (await page.locator(".todo-item:not([hidden]) .q-form textarea").count()) { found = true; break; }
  }
  if (!found) throw new Error(`answered elsewhere, ${theme} ${width}px: no question with a box on /needs-you`);
  await page.evaluate(() => document.fonts.ready);
  const box = page.locator(".todo-item:not([hidden]) .q-form textarea").first();
  await box.fill("Sign-up, I think");
  const [form, item] = await page.evaluate(() => {
    const c = document.querySelector(".todo-item:not([hidden]) .q-form");
    return [c.dataset.form.replaceAll("&", "&amp;"), c.dataset.item.replaceAll("&", "&amp;")];
  });
  await page.route("**/needs-you?fragment=1*", async (route) => {
    const res = await route.fetch();
    let body = await res.text();
    const at = body.indexOf(`data-form="${form}"`);
    const row = `<a class="todo-row is-done" hidden data-item="${item}" data-via="phone" data-answer="sign-up. Both should use it: it's the verb on the button and the noun in the docs."></a>`;
    if (at >= 0) body = body.slice(0, body.lastIndexOf("<section", at)) + row + body.slice(body.indexOf("</section>", at) + 10);
    await route.fulfill({ response: res, body });
  });
  await box.blur();
  const refreshed = page.waitForResponse((r) => r.url().includes("/needs-you?fragment=1"));
  await page.evaluate(() => { window.dispatchEvent(new Event("focus")); document.dispatchEvent(new Event("visibilitychange")); });
  await refreshed;
  const card = page.locator(".q-form.is-answered");
  await card.waitFor();
  await quiet(page);
  await page.unroute("**/needs-you?fragment=1*");
  await steadyShot(card, `${out}/${dir}needs-you-answered-elsewhere-${theme}-${width}.png`);
  await page.evaluate(() => localStorage.clear());
}

// A question withdrawn while he types (sc-12196): its card stays with his words, says so, and offers them to the session
// as a message. The demo can't withdraw, so the next live update leaves the question out, as a withdrawn one would be.
async function withdrawn(page, theme, width, dir = "") {
  await page.goto(base + "/needs-you?kind=questions&where=anywhere", { waitUntil: "networkidle" });
  const rows = await page.evaluate(() => [...document.querySelectorAll("a.todo-row:not([hidden])")].map((a) => a.getAttribute("href")));
  let found = false;
  for (const href of rows) {
    await page.goto(base + href, { waitUntil: "networkidle" });
    if (await page.locator(".todo-item:not([hidden]) .q-form textarea").count()) { found = true; break; }
  }
  if (!found) throw new Error(`withdrawn, ${theme} ${width}px: no question with a box on /needs-you`);
  await page.evaluate(() => document.fonts.ready);
  const box = page.locator(".todo-item:not([hidden]) .q-form textarea").first();
  await box.fill("Both should say sign-up, with the hyphen: it's the verb on the button and the noun in the docs.");
  const form = await page.evaluate(() => document.querySelector(".todo-item:not([hidden]) .q-form").dataset.form.replaceAll("&", "&amp;"));
  await page.route("**/needs-you?fragment=1*", async (route) => {
    const res = await route.fetch();
    let body = await res.text();
    const at = body.indexOf(`data-form="${form}"`);
    if (at >= 0) body = body.slice(0, body.lastIndexOf("<section", at)) + body.slice(body.indexOf("</section>", at) + 10);
    await route.fulfill({ response: res, body });
  });
  await box.blur();
  const refreshed = page.waitForResponse((r) => r.url().includes("/needs-you?fragment=1"));
  await page.evaluate(() => { window.dispatchEvent(new Event("focus")); document.dispatchEvent(new Event("visibilitychange")); });
  await refreshed;
  const card = page.locator(".q-form.is-withdrawn");
  await card.waitFor();
  await quiet(page);
  await page.unroute("**/needs-you?fragment=1*");
  // The three buttons on one row at a phone's width, or Send on a line of its own above the other two.
  const tops = await card.locator(".q-withdrawn-actions button").evaluateAll((bs) => bs.map((b) => Math.round(b.getBoundingClientRect().top)));
  if (!(tops.length === 3 && (new Set(tops).size === 1 || (tops[1] === tops[2] && tops[0] < tops[1])))) throw new Error(`withdrawn, ${theme} ${width}px: the buttons break oddly (${tops})`);
  await stillBox(page, card);
  await steadyShot(card, `${out}/${dir}needs-you-withdrawn-${theme}-${width}.png`);
  await page.evaluate(() => localStorage.clear());
}

// The tab's icon with what waits on the person (crates/fleetlayer-tab-badge): the demo's page must draw it, and
// tab-badge.png shows the icon for a few counts, four times its size and at a tab's 16 pixels.
async function tabBadges(browser) {
  const context = await browser.newContext({ viewport: { width: 640, height: 360 }, deviceScaleFactor: 1 });
  const page = await context.newPage();
  await page.goto(base + "/", { waitUntil: "networkidle" });
  const waiting = await page.evaluate(() => Number(document.body.dataset.waiting));
  if (!(waiting > 0)) throw new Error(`the demo has nothing waiting (data-waiting ${waiting}): no badge to show`);
  await page.waitForFunction(() => document.querySelector('link[rel="icon"]').href.startsWith("data:image/png"), null, {
    timeout: 10000,
  });
  if (!(await page.title()).startsWith(`(${waiting}) `)) throw new Error(`no count in the title: ${await page.title()}`);
  await page.evaluate(async () => {
    const { badgedIcon, badgeLabel } = await import("/_/assets/tab-badge.js");
    const strip = document.createElement("div");
    strip.className = "badge-strip";
    Object.assign(strip.style, { display: "flex", gap: "24px", alignItems: "end", padding: "24px", background: "#fff" });
    for (const n of [0, 1, 7, 42, 120]) {
      const src = n ? await badgedIcon("/_/assets/icon.svg", badgeLabel(n), '"Inter Variable", sans-serif') : "/_/assets/icon.svg";
      for (const size of [64, 16]) {
        const img = document.createElement("img");
        img.src = src;
        img.width = size;
        img.height = size;
        strip.append(img);
      }
    }
    document.body.replaceChildren(strip);
    await Promise.all([...strip.querySelectorAll("img")].map((i) => i.decode()));
  });
  await page.locator(".badge-strip").screenshot({ path: `${out}/tab-badge.png`, animations: "disabled" });
  await context.close();
}

// Needs you with nothing waiting (Nathan, 10 Dec 2026): the demo always has something waiting, so its waiting rows
// are taken off the page as answering the last one does, and the page's own script turns the list into the empty
// state (the logo's squares, what the agents are doing, the last answers). Shot at 1440, 1024 and 390.
async function caughtUp(page, theme, width) {
  const sizes = width === 1440 ? [[1440, 900], [1024, 768]] : [[width, 844]];
  for (const [w, h] of sizes) {
    await page.setViewportSize({ width: w, height: h });
    await page.goto(base + "/needs-you?where=all", { waitUntil: "networkidle" });
    await page.evaluate(() => document.fonts.ready);
    await page.evaluate(() => {
      for (const r of document.querySelectorAll('a.todo-row:not([data-view="done"])')) r.remove();
      // The sidebar's count follows the live stream, which would have gone to 0 with the last answer: match it.
      for (const c of document.querySelectorAll(".side-nav .nav-count")) c.hidden = true;
      const box = document.querySelector(".todo-find input");
      box.dispatchEvent(new Event("input", { bubbles: true }));
    });
    const ok = await page.evaluate(() => {
      const t = document.querySelector(".todo.is-caught-up .todo-none:not([hidden])");
      return Boolean(t && t.querySelector(".caught-up-line") && t.querySelector(".caught-up-row"));
    });
    if (!ok) throw new Error(`Needs you, ${theme} ${w}px: nothing waiting didn't show the empty state with its lines`);
    await page.screenshot({ path: `${out}/needs-you-caught-up-${theme}-${w}.png`, animations: "disabled", caret: "hide" });
  }
  await page.setViewportSize({ width, height: width === 1440 ? 900 : 844 });
}

// The message box with a long draft of several lines (Nathan, 10 Dec 2026: Stop and Send squeezed a multi-line message
// into a narrow column). Past one line the text takes the box's whole width, with the buttons on a row under it: a
// narrower text column fails the run. The draft is cleared after, so no other shot starts with it.
async function composerDraft(page, theme, width) {
  await page.goto(base + "/sessions/workers/d1f0", { waitUntil: "networkidle" });
  await page.evaluate(() => document.fonts.ready);
  // The conversation arrives after the page (sc-12016): drawn later, it scrolls to the bottom and hides Latest again.
  await page.waitForFunction(() => !document.querySelector(".chat-loading"));
  await quiet(page);
  const text = page.locator(".composer-text");
  await text.fill(
    "Before you merge, three things:\n\n1. Run the EU tests again with the cache off, since the rounding change touches both regions.\n2. Keep the old behaviour behind a flag until the March invoices are out.\n3. Add a line to the changelog under Unreleased.",
  );
  // "Latest", as when the reader has scrolled up and a message arrives: it sits above the box, never over the draft
  // (Nathan, 10 Dec 2026).
  // Scrolled up first: at the bottom the page's own scroll handler hides Latest again.
  await page.evaluate(() => window.scrollBy(0, -320));
  await quiet(page);
  // Held open for the shot: a late scroll event (layout settling) would otherwise hide it again before the capture.
  await page.evaluate(() => {
    const jump = document.querySelector(".chat-jump");
    jump.hidden = false;
    window.__holdJump = new MutationObserver(() => { if (jump.hidden) jump.hidden = false; });
    window.__holdJump.observe(jump, { attributes: true, attributeFilter: ["hidden"] });
  });
  const got = await page.evaluate(() => {
    const box = document.querySelector(".composer-box").getBoundingClientRect();
    const text = document.querySelector(".composer-text").getBoundingClientRect();
    const jump = document.querySelector(".chat-jump").getBoundingClientRect();
    return { box: box.width, text: text.width, boxTop: box.top, jumpBottom: jump.bottom, jumpWidth: jump.width };
  });
  if (!got.jumpWidth || got.jumpBottom < 0) throw new Error(`composer, ${theme} ${width}px: Latest isn't showing`);
  if (got.text < got.box * 0.85) throw new Error(`composer, ${theme} ${width}px: a long draft is ${Math.round(got.text)}px wide in a ${Math.round(got.box)}px box`);
  if (got.jumpBottom > got.boxTop) throw new Error(`composer, ${theme} ${width}px: Latest ends at ${Math.round(got.jumpBottom)}px, over the message box at ${Math.round(got.boxTop)}px`);
  if (!(await page.evaluate(() => document.querySelector(".chat-jump").getBoundingClientRect().width))) {
    throw new Error(`composer, ${theme} ${width}px: Latest went away before the shot`);
  }
  await page.screenshot({ path: `${out}/session-composer-draft-${theme}-${width}.png`, animations: "disabled", caret: "hide" });
  // The same in Fleetlayer for Chrome's side panel (body.framed), where Latest sat a fixed distance from the bottom and
  // so over a draft of several lines (Nathan, 11 Dec 2026).
  const framed = await page.evaluate(async () => {
    document.body.classList.add("framed");
    await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
    const box = document.querySelector(".composer-box").getBoundingClientRect();
    const jump = document.querySelector(".chat-jump").getBoundingClientRect();
    document.body.classList.remove("framed");
    return { boxTop: box.top, jumpBottom: jump.bottom, jumpWidth: jump.width };
  });
  if (!framed.jumpWidth) throw new Error(`composer, side panel, ${theme} ${width}px: Latest isn't showing`);
  if (framed.jumpBottom > framed.boxTop) throw new Error(`composer, side panel, ${theme} ${width}px: Latest ends at ${Math.round(framed.jumpBottom)}px, over the message box at ${Math.round(framed.boxTop)}px`);
  await page.evaluate(() => { window.__holdJump.disconnect(); document.querySelector(".chat-jump").hidden = true; });
  await text.fill("");
}

// Between the phone and the desktop (Nathan, 10 Dec 2026: Needs you's filter bar fell apart in a window about 1,000
// pixels wide while the 1440 and 390 shots looked right): every page at 1024, the pages with a list beside their detail
// at 768, and a session's page as Fleetlayer for Chrome's side panel shows it (400 wide, the panel's header: src/panel.rs).
const listAndDetail = ["needs-you", "needs-you-approval", "needs-you-reveal"];
const panelPages = ["session", "session-asked", "session-prompt", "session-question"];
// They go in mid/, so the public gallery's patterns (overview-light*, at 1440 and 390) never take them in.
async function midWidths(browser, theme) {
  mkdirSync(`${out}/mid`, { recursive: true });
  const waits = pages.map(([n]) => n).filter((n) => n.startsWith("usage-wait-"));
  const choosing = mode.startsWith("fleet-choose");
  const runs = choosing
    ? [1024, 768, 400].map((width) => ({ width, height: width === 768 ? 1024 : 800, names: pages.map(([n]) => n) }))
    : mode === "fleet-capped"
    ? [
        { width: 1024, height: 768, names: waits },
        { width: 768, height: 1024, names: waits },
        { width: 400, height: 800, names: waits },
      ]
    : [
        { width: 1024, height: 768, names: pages.map(([n]) => n) },
        { width: 768, height: 1024, names: listAndDetail },
        { width: 400, height: 800, names: panelPages, panel: true },
      ];
  for (const { width, height, names, panel } of runs) {
    const context = await browser.newContext({
      viewport: { width, height }, colorScheme: theme, deviceScaleFactor: 1,
      ...(panel ? { extraHTTPHeaders: { "X-Fleetlayer-Panel": "1" } } : {}),
    });
    const page = await context.newPage();
    for (const [name, path, open] of pages.filter(([n]) => names.includes(n))) {
      await page.goto(base + path, { waitUntil: "networkidle" });
      await page.evaluate(() => document.fonts.ready);
      if (open) await page.locator(open).click();
      await page.evaluate(() => window.scrollTo(0, 0));
      // The whole conversation, so the shot is the same every run. In the panel it scrolls in its own box, which the
      // window's scroll doesn't move: Earlier is pressed until the start is in.
      for (let i = 0; i < 20 && await page.$("[data-chat] .chat-older a"); i++) {
        // In the page, not a pointer click: the live update can redraw the link between finding it and clicking it.
        await page.evaluate(() => document.querySelector("[data-chat] .chat-older a")?.click());
        await page.waitForTimeout(300);
      }
      if (await page.$("[data-chat] .chat-older")) {
        await page.waitForFunction(() => !document.querySelector("[data-chat] .chat-older"), null, { timeout: 10000 });
      }
      await page.evaluate(() => window.scrollTo(0, 0));
      await page.evaluate(() => {
        for (const foot of document.querySelectorAll(".chat-foot")) foot.style.position = "static";
      });
      await atTop(page);
      await page.screenshot({
        path: `${out}/mid/${name}${panel ? "-panel" : ""}-${theme}-${width}.png`,
        fullPage: true,
        animations: "disabled",
        caret: "hide",
      });
    }
    // A question card that left Needs you while open, in the detail pane where mid widths break (sc-12965): answered
    // elsewhere, and withdrawn.
    if (!choosing && mode !== "fleet-capped" && !browserKeys && !firstRun) {
      const dir = panel ? "mid/panel-" : "mid/";
      await answeredElsewhere(page, theme, width, dir);
      await withdrawn(page, theme, width, dir);
    }
    await context.close();
  }
}

mkdirSync(out, { recursive: true });
const browser = await chromium.launch(process.env.CHROMIUM_PATH ? { executablePath: process.env.CHROMIUM_PATH } : {});
try {
  for (const theme of ["light", "dark"]) {
    for (const [width, height] of widths) {
      const context = await browser.newContext({ viewport: { width, height }, colorScheme: theme, deviceScaleFactor: 1 });
      const page = await context.newPage();
      for (const [name, path, open] of pages) {
        await page.goto(base + path, { waitUntil: "networkidle" });
        await page.evaluate(() => document.fonts.ready);
        // A fold to open first (Show all on the usage-limit card).
        if (open) await page.locator(open).click();
        // A session's page is sent before its conversation, which its script reads (sc-12016): shot once it's in.
        await page.waitForFunction(() => !document.querySelector(".chat-loading"));
        // From the top: a page that scrolls itself (a session's chat opens at its newest message) would otherwise
        // catch the sticky sidebar or top bar partway down the full-page shot.
        await page.evaluate(() => window.scrollTo(0, 0));
        // At the top, a chat loads its earlier messages and scrolls by their height to keep the reader's place: wait for
        // the whole conversation, then go back to the top, so the shot is the same every run.
        if (await page.$("[data-chat] .chat-older")) {
          await page.waitForFunction(() => !document.querySelector("[data-chat] .chat-older"), null, { timeout: 10000 });
          await page.evaluate(() => window.scrollTo(0, 0));
        }
        // A full-page shot is one tall window, so the chat's message box, stuck to the window's bottom, would land
        // wherever the first window ended, over the conversation: in the shot it sits where it does at the end.
        // (Set through the CSSOM: the dashboard's policy refuses an inline style sheet.)
        await page.evaluate(() => {
          for (const foot of document.querySelectorAll(".chat-foot")) foot.style.position = "static";
        });
        await atTop(page);
        await page.screenshot({
          path: `${out}/${name}-${theme}-${width}.png`,
          fullPage: true,
          animations: "disabled",
          caret: "hide",
        });
      }
      if (!browserKeys && !firstRun) {
        await sessionWindow(page, theme, width);
        await sessionWindow(page, theme, width, "/sessions/workers/44aa", "session-asked-end");
        await caughtUp(page, theme, width);
        await composerDraft(page, theme, width);
        // The Share form on its own: its "For" sits below the fold of the Details panel in session-share (sc-11058).
        await page.goto(base + "/sessions/workers/d1f0?share=1", { waitUntil: "networkidle" });
        await page.evaluate(() => document.fonts.ready);
        // The form sits in the details panel, which scrolls inside its own box, so it's an element shot (Playwright
        // scrolls inner boxes to it; a full-page capture is one window tall here and cuts it off). Live updates landing
        // between measuring and capturing showed the Sharing list above it instead (#215's builds 2498 and 2577, #216's
        // 2552). So: in view, the page quiet, the box still, and then shot again until two captures in a row are the
        // same, byte for byte.
        const form = page.locator(".share-form");
        await form.scrollIntoViewIfNeeded();
        await quiet(page);
        await stillBox(page, form);
        await steadyShot(form, `${out}/session-share-form-${theme}-${width}.png`);
        // Rename, in the same Details panel (sc-12754), shot the same way.
        const rename = page.locator('section[aria-labelledby="s-rename"]');
        await rename.scrollIntoViewIfNeeded();
        await quiet(page);
        await stillBox(page, rename);
        await steadyShot(rename, `${out}/session-rename-${theme}-${width}.png`);
        if (width === 1440) await selectOpen(page, theme);
        await capEdit(page, theme, width);
      }
      if (!browserKeys && !firstRun && width === 390) await stepNote(page, theme, width);
      if (!browserKeys && !firstRun) await promptAnswered(page, theme, width);
      if (!browserKeys && !firstRun) await withdrawn(page, theme, width);
      if (!browserKeys && !firstRun) await answeredElsewhere(page, theme, width);
      await context.close();
    }
    if (!browserKeys && !firstRun && theme === "light") await tabBadges(browser);
    if ((!browserKeys && !firstRun) || mode === "fleet-capped" || mode.startsWith("fleet-choose")) await midWidths(browser, theme);
    if (browserKeys || firstRun) continue;
    const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 1 });
    const page = await context.newPage();
    mkdirSync(`${out}/architecture`, { recursive: true });
    for (const layout of layouts) {
      // Chromium's full-page screenshot of a bare SVG document never finishes, so the SVG goes inside a page.
      const res = await page.request.get(`${base}/architecture.svg?layout=${layout}&theme=${theme}`);
      if (!res.ok()) throw new Error(`architecture.svg ${layout} ${theme}: ${res.status()}`);
      const svg = (await res.text()).replace(/^<\?xml[^>]*>/, "");
      await page.setContent(`<!doctype html><html><body style="margin:0">${svg}</body></html>`);
      await page.evaluate(() => document.fonts.ready);
      await page.locator("svg.arch").screenshot({ path: `${out}/architecture/${layout}-${theme}-1440.png`, animations: "disabled" });
    }
    await context.close();
  }
} finally {
  await browser.close();
}
