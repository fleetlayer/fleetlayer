// The page's chat on phones (sc-10566), for VisualCI: an iPhone in WebKit and an Android phone in Chromium, each with
// its device profile (touch, a phone's screen and pixel density), light and dark, against `fleetlayer-pages demo`. The
// flows: the page with the Chat button, the chat open, typing with the keyboard up, a long thread with messages
// waiting and refused, quoting a selection, attachments, the length banner, a long paste, and the chat closed again.
//
//   node scripts/screenshots/pages-phone.mjs [base URL] [out dir]
//
// Writes <out>/<device>/<screen>-<theme>.png (device: iphone or android); the Screenshots workflow sends each device's
// folder as its own platform. A headless browser has no on-screen keyboard: "typing" makes the window shorter by a
// keyboard's height, which is what the chat follows (visualViewport) on both. PLAYWRIGHT_MODULE as in take.mjs; PHONES=iphone
// or android for one of them. Every name and message is made up.
import { mkdirSync } from "node:fs";

const base = process.argv[2] ?? "http://127.0.0.1:7695";
const out = process.argv[3] ?? "screenshots-phone";
const pw = await import(process.env.PLAYWRIGHT_MODULE ?? "playwright");
const only = process.env.PHONES?.split(",");

const page = "/demo/2026-11-28-signing-qa/";
const host = new URL(base).hostname;
// 390 and 360 pixels wide: the common iPhone and Android widths. The keyboard's height on each, in CSS pixels.
const phones = [
  { name: "iphone", engine: "webkit", device: "iPhone 13", keyboard: 336 },
  { name: "android", engine: "chromium", device: "Galaxy S8", keyboard: 300 },
].filter((d) => !only || only.includes(d.name));

setTimeout(() => {
  console.error("pages-phone.mjs: still running after five minutes, giving up");
  process.exit(1);
}, 5 * 60 * 1000).unref();

const words = (n) => "The signature box clips at 320 pixels. ".repeat(Math.ceil(n / 39) + 1).slice(0, n);

// Messages sent during a run get the demo service's real time, not the page's fixed clock: pin every time that isn't
// on the demo's day to one after the thread, so two runs of the same commit show the same times.
function pinned(v) {
  if (Array.isArray(v)) return v.map(pinned);
  if (!v || typeof v !== "object") return v;
  const o = Object.fromEntries(Object.entries(v).map(([k, x]) => [k, pinned(x)]));
  if (typeof o.at === "string" && !o.at.startsWith("2026-11-29")) o.at = "2026-11-29T10:31:00.000Z";
  return o;
}

// The session's state, pinned too: both phones and both themes run against one demo service at once, so a message
// another run just sent can leave the session working when this run looks (chat, chat-typing and chat-attach flipped
// between Working and Idle from one build to the next). The long thread sets its own.
// The notices a page's editor sends its agent ("I've started editing this page…") are left out for the same reason:
// the dashboard's edit shots run against the same service, so the thread held more or fewer of them from one build to
// the next (chat-attach-light, 8 Dec 2026).
const EDIT_NOTICE = /^I(?:'ve started editing| stopped editing| saved my edits to) this page/;
function steady(j) {
  if (!j || typeof j !== "object" || Array.isArray(j)) return j;
  const out = "status" in j ? { ...j, status: "idle" } : { ...j };
  if (Array.isArray(j.messages)) out.messages = j.messages.filter((m) => !EDIT_NOTICE.test(m?.text ?? ""));
  return out;
}

// The chat's answers on their way to the page, with their times pinned.
async function pinTimes(p, rewrite = (j) => j) {
  await p.route(/\/_\/chat\/demo\//, async (route) => {
    // The events stream never ends: it passes untouched (it only says when to fetch again).
    if (new URL(route.request().url()).pathname.endsWith("/events")) return route.continue();
    const res = await route.fetch();
    const type = res.headers()["content-type"] ?? "";
    if (!type.includes("json")) return route.fulfill({ response: res });
    const json = pinned(await res.json());
    await route.fulfill({ response: res, json: route.request().method() === "GET" ? rewrite(steady(json)) : json });
  });
}

// A long thread, for the chat's own state: the demo's two messages, then a back and forth, one message waiting while
// the agent works and one the service refused.
function thread(real) {
  const at = (min) => new Date(Date.UTC(2026, 10, 29, 10, min)).toISOString();
  const said = [
    ["person:sam", "Does it still fit with the long name, Maximiliana Oyelaran-Whitcombe?"],
    ["qa@build-server", "<p>Yes: the name wraps under the box at 320 pixels instead of pushing it wider.</p>"],
    ["person:sam", "And the date field next to it?"],
    ["qa@build-server", "<p>It moves under the signature below 360 pixels. Both widths are in the page now.</p>"],
    ["person:sam", "Great. Can you check the confirmation screen too?"],
    ["qa@build-server", "<p>The confirmation screen was fine at every width. I added it to <strong>Phone</strong> with the others.</p>"],
  ];
  const messages = [...real.messages];
  said.forEach(([from, text], i) => {
    const id = `demo-t${i}`;
    messages.push(from.startsWith("person:")
      ? { id, at: at(16 + i * 2), from, to: real.session, text, state: "sent" }
      : { id, at: at(16 + i * 2), from, text: text.replace(/<[^>]+>/g, ""), html: text });
  });
  messages.push({ id: "demo-f", at: at(29), from: "person:sam", to: real.session, text: "Here's the full trace.", state: "failed", error: "that session doesn't take files" });
  messages.push({ id: "demo-w", at: at(30), from: "person:sam", to: real.session, text: "One more: the button label is cut off on the small phone.", state: "waiting" });
  return { ...real, messages, status: "working" };
}

async function shot(p, dir, name, theme) {
  await p.evaluate(async () => {
    const loaded = Promise.all([
      document.fonts.ready,
      ...[...document.images].map((i) => (i.complete ? null : new Promise((ok) => { i.onload = i.onerror = ok; }))),
    ]);
    await Promise.race([loaded, new Promise((ok) => setTimeout(ok, 10000))]);
  });
  await p.waitForTimeout(150); // the chat's scroll and the textarea's growth settle
  console.log(`${dir}/${name}-${theme}`);
  await p.screenshot({ path: `${out}/${dir}/${name}-${theme}.png`, animations: "disabled", caret: "hide" });
}

// The keyboard up, as a window shorter by its height. An open chat fits itself to the window on visualViewport's
// resize, which WebKit sometimes sends late: the quote shot then caught the chat at its old height, its thread at the
// top and the box below the screen (builds 3807, 3822). So wait until it fits, with the thread at its end; if it hasn't
// after 2 seconds, send the resize the keyboard would have, and fail if even that leaves it unfitted.
async function keyboard(p, phone, vp, up) {
  await p.setViewportSize({ width: vp.width, height: up ? vp.height - phone.keyboard : vp.height });
  if (await fitted(p, 2000)) return;
  await p.evaluate(() => window.visualViewport?.dispatchEvent(new Event("resize")));
  if (!(await fitted(p, 3000))) throw new Error(`the chat didn't fit the ${up ? "shorter" : "full"} window`);
}

/** True once an open chat (or no chat) has ended at the window's bottom, its thread at the newest message, for five
 * frames running; false if that hasn't happened within `ms`. */
async function fitted(p, ms) {
  return p.evaluate(
    (ms) =>
      new Promise((done) => {
        const end = Date.now() + ms;
        let last = "";
        let same = 0;
        const frame = () => {
          const chat = document.querySelector(".chat");
          const msgs = chat?.querySelector(".msgs");
          let key = "none";
          if (chat && !chat.hidden && getComputedStyle(chat).display !== "none" && msgs) {
            const r = chat.getBoundingClientRect();
            const fits = Math.abs(r.bottom - window.innerHeight) < 2;
            const atEnd = msgs.scrollHeight - msgs.scrollTop - msgs.clientHeight < 2;
            key = fits && atEnd ? `${r.top},${r.height},${msgs.scrollTop}` : "";
          }
          same = key && key === last ? same + 1 : 0;
          last = key;
          if (same >= 5) return done(true);
          if (Date.now() > end) return done(false);
          requestAnimationFrame(frame);
        };
        requestAnimationFrame(frame);
      }),
    ms,
  );
}

async function flows(browser, phone, theme) {
  const profile = pw.devices[phone.device];
  const context = await browser.newContext({ ...profile, colorScheme: theme });
  await context.addCookies([{ name: "pages_session", value: "demo-session", domain: host, path: "/" }]);
  const p = await context.newPage();
  p.setDefaultTimeout(20000);
  await p.clock.setFixedTime(new Date("2026-11-29T10:32:00"));
  await pinTimes(p);
  const vp = profile.viewport;
  const dir = phone.name;

  // The page, and its bar with the Chat button.
  await p.goto(base + page, { waitUntil: "load" });
  await p.waitForSelector('#live[data-state="on"]');
  await p.waitForSelector(".chat-toggle");
  await shot(p, dir, "page", theme);

  // Open: the chat covers the page, its box at the bottom.
  await p.tap(".chat-toggle");
  await p.waitForSelector(".chat .msg.agent");
  await p.evaluate(() => document.activeElement?.blur());
  await shot(p, dir, "chat", theme);

  // Typing with the keyboard up: three lines, the box grown, the composer above the keyboard.
  await p.tap(".chat .box");
  await keyboard(p, phone, vp, true);
  await p.fill(".chat .box", "Checked on my phone:\nthe box fits now,\nbut the date field still wraps oddly.");
  await shot(p, dir, "chat-typing", theme);
  await p.fill(".chat .box", "");
  await keyboard(p, phone, vp, false);
  await p.evaluate(() => document.activeElement?.blur());

  // Attachments, the banner near and past the limit, and a long paste attached as a file.
  await p.waitForSelector(".chat .attach:not([hidden])");
  await p.evaluate(async () => {
    const c = document.createElement("canvas");
    c.width = 390;
    c.height = 640;
    const g = c.getContext("2d");
    g.fillStyle = "#eef0f5";
    g.fillRect(0, 0, 390, 640);
    g.fillStyle = "#4f46e5";
    g.fillRect(24, 40, 342, 48);
    g.strokeStyle = "#c2410c";
    g.lineWidth = 8;
    g.strokeRect(24, 260, 400, 120);
    const png = await new Promise((done) => c.toBlob(done, "image/png"));
    const dt = new DataTransfer();
    dt.items.add(new File([png], "phone.png", { type: "image/png" }));
    dt.items.add(new File(["GET /sign 200\nlayout: box 340px > column 320px\n"], "console-log.txt", { type: "text/plain" }));
    document.querySelector(".chat .composer").dispatchEvent(new DragEvent("drop", { dataTransfer: dt, bubbles: true, cancelable: true }));
  });
  await p.waitForSelector(".chat .attachments .attachment.is-picture img");
  await p.fill(".chat .box", words(9412));
  await p.evaluate(() => document.activeElement?.blur());
  await shot(p, dir, "chat-attach", theme);
  await p.fill(".chat .box", words(10240));
  await p.evaluate(() => document.activeElement?.blur());
  await shot(p, dir, "chat-over", theme);
  await p.fill(".chat .box", "Here's the whole log:");
  await p.evaluate((text) => {
    const dt = new DataTransfer();
    dt.setData("text/plain", text);
    document.querySelector(".chat .box").dispatchEvent(new ClipboardEvent("paste", { clipboardData: dt, bubbles: true, cancelable: true }));
  }, words(23410));
  await p.waitForSelector(".chat .limit-banner.is-note");
  await p.evaluate(() => document.activeElement?.blur());
  await shot(p, dir, "chat-paste", theme);

  // Each attachment's remove button, and the box emptied.
  while (await p.locator(".chat .attachment-remove").count()) await p.locator(".chat .attachment-remove").first().tap();
  await p.fill(".chat .box", "");

  // Closed again: the page as it was, scrolled where it was.
  await p.tap(".chat .chat-close");
  await p.waitForSelector(".chat", { state: "hidden" });
  await shot(p, dir, "closed", theme);

  // Quoting: a sentence selected on the page, the button that asks about it, then the chat with the quote.
  await p.evaluate(() => {
    const walk = document.createTreeWalker(document.querySelector("#content .prose"), NodeFilter.SHOW_TEXT);
    let text = walk.nextNode();
    while (text && !(text.length > 30 && text.parentElement.closest("[data-src]"))) text = walk.nextNode();
    text.parentElement.scrollIntoView({ block: "center" });
    const r = document.createRange();
    r.setStart(text, 0);
    r.setEnd(text, Math.min(text.length, 48));
    const s = getSelection();
    s.removeAllRanges();
    s.addRange(r);
  });
  await p.waitForSelector(".sel-pill.bottom");
  await shot(p, dir, "quote-pill", theme);
  await p.tap(".sel-pill");
  await p.waitForSelector(".chat .quoted-panel:not([hidden])");
  await keyboard(p, phone, vp, true);
  await shot(p, dir, "quote", theme);
  await context.close();

  // A long thread with a message waiting and one refused, while the agent works: the chat's state comes from the
  // service, so it's replaced on its way to the page.
  const c2 = await browser.newContext({ ...profile, colorScheme: theme });
  await c2.addCookies([{ name: "pages_session", value: "demo-session", domain: host, path: "/" }]);
  const p2 = await c2.newPage();
  p2.setDefaultTimeout(20000);
  await p2.clock.setFixedTime(new Date("2026-11-29T10:32:00"));
  await pinTimes(p2, (j) => (j && Array.isArray(j.messages) ? thread(j) : j));
  await p2.goto(base + page, { waitUntil: "load" });
  await p2.tap(".chat-toggle");
  await p2.waitForSelector(".chat .msg-state.fail");
  await p2.evaluate(() => document.activeElement?.blur());
  await shot(p2, dir, "chat-thread", theme);
  await c2.close();
}

for (const phone of phones) {
  mkdirSync(`${out}/${phone.name}`, { recursive: true });
  const browser = await pw[phone.engine].launch();
  try {
    for (const theme of ["light", "dark"]) await flows(browser, phone, theme);
  } finally {
    await browser.close();
  }
}
