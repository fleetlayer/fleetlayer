// Screenshots of the pages site for VisualCI: `fleetlayer-pages demo` serves a made-up space with fixed pages and
// history, one made-up person signed in, so two runs of the same commit are identical and a changed pixel means
// changed code. The editor is shown side by side on a wide screen and as Source and Preview on a phone, and with the
// banner a change on disk brings while someone edits, in each theme and width; and a page of things wider than a
// phone, checked to scroll inside themselves (sc-13292).
//
//   node scripts/screenshots/pages.mjs [base URL] [out dir] [the demo's vault folder]
//
// Writes <out>/pages-<screen>-<theme>-<width>.png. The vault folder (the demo prints it) is where the banner's change
// is written; without it that screen is skipped. PLAYWRIGHT_MODULE and CHROMIUM_PATH as in take.mjs.
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";

const base = process.argv[2] ?? "http://127.0.0.1:7695";
const out = process.argv[3] ?? "screenshots";
const vault = process.argv[4];
const file = vault && `${vault}/demo/2026-11-28-signing-qa/index.md`;
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? "playwright");

const page = "/demo/2026-11-28-signing-qa/";
const widths = [
  [1440, 900],
  [390, 844],
];

mkdirSync(out, { recursive: true });
const browser = await chromium.launch(process.env.CHROMIUM_PATH ? { executablePath: process.env.CHROMIUM_PATH } : {});
const host = new URL(base).hostname;

// The whole run gives up after five minutes rather than holding the job to its time limit with nothing in the log.
setTimeout(() => {
  console.error("pages.mjs: still running after five minutes, giving up");
  process.exit(1);
}, 5 * 60 * 1000).unref();

async function shot(p, name, theme, width, full = true) {
  // Fonts and images loaded, but never waiting more than ten seconds on them.
  await p.evaluate(async () => {
    const loaded = Promise.all([
      document.fonts.ready,
      ...[...document.images].map((i) => (i.complete ? null : new Promise((ok) => { i.onload = i.onerror = ok; }))),
    ]);
    await Promise.race([loaded, new Promise((ok) => setTimeout(ok, 10000))]);
  });
  // The Live badge settled (sc-12943): it starts "connecting" (grey), turns "on" (green) once the page's update stream
  // is open, and is "updated" for a moment after a change. Not "networkidle": that stream stays open.
  await p.waitForFunction(() => {
    const live = document.getElementById("live");
    return !live || live.dataset.state === "on" || live.dataset.state === "off";
  });
  console.log(`pages-${name}-${theme}-${width}`);
  await p.screenshot({ path: `${out}/pages-${name}-${theme}-${width}.png`, fullPage: full, animations: "disabled", caret: "hide" });
}

// The editor without its cursor or the cursor's line highlighted, so a shot doesn't depend on timing. (The page's
// policy refuses an added style sheet; style attributes are allowed.)
async function steady(p) {
  await p.evaluate(() => {
    document.activeElement?.blur();
    for (const e of document.querySelectorAll(".cm-activeLine, .cm-activeLineGutter")) e.style.background = "transparent";
  });
}

// The page's chat (sc-10554): open, then with a picture and a file attached and the length banner counting, then past
// the limit, then with a paste past the limit attached as a text file. Files arrive as a drop and a paste would, made
// in the page, so nothing depends on the machine.
async function chatShots(p, theme, width) {
  // A fixed clock: the chat's day line and a pasted file's name come from it.
  await p.clock.setFixedTime(new Date("2026-11-29T10:20:00"));
  await p.goto(base + page, { waitUntil: "load" });
  await p.click(".chat-toggle");
  await p.waitForSelector(".chat .msg.agent");
  await p.waitForSelector(".chat .attach:not([hidden])");
  await shot(p, "chat", theme, width, false);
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
    g.lineWidth = 4;
    g.strokeRect(24, 380, 400, 120);
    const png = await new Promise((done) => c.toBlob(done, "image/png"));
    const dt = new DataTransfer();
    dt.items.add(new File([png], "phone.png", { type: "image/png" }));
    dt.items.add(new File(["GET /sign 200\nlayout: box 340px > column 320px\n"], "console-log.txt", { type: "text/plain" }));
    const form = document.querySelector(".chat .composer");
    form.dispatchEvent(new DragEvent("drop", { dataTransfer: dt, bubbles: true, cancelable: true }));
  });
  await p.waitForSelector(".chat .attachments .attachment.is-picture img");
  const words = (n) => "The signature box clips at 320 pixels. ".repeat(Math.ceil(n / 39) + 1).slice(0, n);
  await p.fill(".chat .box", words(9412));
  await p.evaluate(() => document.activeElement?.blur());
  await shot(p, "chat-attach", theme, width, false);
  await p.fill(".chat .box", words(10240));
  await p.evaluate(() => document.activeElement?.blur());
  await shot(p, "chat-over", theme, width, false);
  await p.fill(".chat .box", "Here's the whole log:");
  await p.evaluate((text) => {
    const dt = new DataTransfer();
    dt.setData("text/plain", text);
    document.querySelector(".chat .box").dispatchEvent(new ClipboardEvent("paste", { clipboardData: dt, bubbles: true, cancelable: true }));
  }, words(23410));
  await p.waitForSelector(".chat .limit-banner.is-note");
  await p.evaluate(() => document.activeElement?.blur());
  await shot(p, "chat-paste", theme, width, false);
}

// Chrome draws a loading spinner on a video until it has data, and hides it only at the end of a spin, which never
// comes once the shot freezes animations. So a shot loads the whole (tiny) clip, seeks to a frame with the square in
// it, and lets a spin finish before it's taken. canplaythrough can come before the whole clip is in, and the player's
// bar draws the buffered part lighter, so it waits until all of it is buffered (pages-media changed between runs on
// that alone). Even then the bar and the frame are drawn when the player gets round to them: the shots still changed
// between runs on the bar's buffered part and on which frame showed at 0:01. So once it's all in, the frame is sought
// again and waited for until it's on screen, and the player's controls are drawn afresh.
async function settleVideos(p) {
  await p.evaluate(() => Promise.all([...document.querySelectorAll("video")].map((v) => new Promise((ok) => {
    v.preload = "auto";
    v.addEventListener("canplaythrough", () => { v.addEventListener("seeked", ok, { once: true }); v.currentTime = 1.5; }, { once: true });
    v.load();
  }))));
  await p.waitForFunction(() => [...document.querySelectorAll("video")].every((v) =>
    v.buffered.length === 1 && v.buffered.start(0) === 0 && v.buffered.end(0) >= v.duration - 0.05));
  await p.evaluate(() => Promise.all([...document.querySelectorAll("video")].map((v) => new Promise((ok) => {
    const done = setTimeout(ok, 3000);
    v.controls = false;
    v.requestVideoFrameCallback(() => {
      v.controls = true;
      requestAnimationFrame(() => requestAnimationFrame(() => { clearTimeout(done); ok(); }));
    });
    v.currentTime = 1.5;
  }))));
  await p.waitForTimeout(1500);
}

// Reviewing a video (sc-12396): the cut's chat with the review it was sent and the agent's answer marking two comments
// done, then the review screen with two draft comments for round 2, a box drawn on the paused frame and a third comment
// being written, then round 1's earlier cut playing, then the narration's review with its waveform.
async function reviewShots(p, theme, width) {
  await p.clock.setFixedTime(new Date("2026-11-25T14:20:00"));
  const cut = "/demo/2026-11-25-opening-cut/";
  await p.goto(base + cut, { waitUntil: "load" });
  await p.click(".chat-toggle");
  await p.waitForSelector(".chat .review-card");
  await p.waitForSelector(".chat .msg.agent");
  await settleVideos(p);
  await shot(p, "review-chat", theme, width, false);
  await p.evaluate((key) => localStorage.setItem(key, JSON.stringify({ note: "", comments: [
    { at: 400, text: "Still starts a beat early: wait until the screen is fully in." },
    { at: 1200, end: 2100, text: "Better. Ease out of it rather than stopping dead." },
  ] })), "fleetlayer-pages-review:demo/2026-11-25-opening-cut:opening.webm");
  await p.goto(base + cut + "?review=opening.webm&t=2.6", { waitUntil: "load" });
  await p.waitForSelector(".review video");
  // On a phone the chat covers the page: the shot is of the review.
  if (width < 1104 && await p.isVisible(".chat-close")) await p.click(".chat-close");
  await settleReviewVideo(p, 2.6);
  const r = await p.locator(".review-marks").boundingBox();
  await p.mouse.move(r.x + r.width * 0.61, r.y + r.height * 0.3);
  await p.mouse.down();
  await p.mouse.move(r.x + r.width * 0.83, r.y + r.height * 0.68, { steps: 4 });
  await p.mouse.up();
  await p.fill(".review-box", "Line the square up with this column.");
  await p.waitForTimeout(800);
  // Unfocused and from the top, so the bar is where it belongs in a full-page shot.
  await p.evaluate(() => { document.activeElement?.blur(); window.scrollTo(0, 0); });
  await shot(p, "review", theme, width);
  // Round 1 was about the first cut, which the page's history still plays: its first comment, on that cut.
  await p.click(".review-round .review-when");
  await p.waitForSelector(".review.is-old-cut");
  await settleReviewVideo(p, 0.4);
  await p.evaluate(() => { document.activeElement?.blur(); window.scrollTo(0, 0); });
  await shot(p, "review-earlier-cut", theme, width);
  // The narration's review: its waveform on the timeline.
  await p.goto(base + cut + "?review=narration.wav", { waitUntil: "load" });
  if (width < 1104 && await p.isVisible(".chat-close")) await p.click(".chat-close");
  await p.waitForSelector('.review-timeline[data-wave="ready"]');
  await p.evaluate(() => { document.activeElement?.blur(); window.scrollTo(0, 0); });
  await shot(p, "review-audio", theme, width);
}

// The review screen's video, all of it in, at second t, before a shot (as for the media page's player).
async function settleReviewVideo(p, t) {
  await p.evaluate(() => new Promise((ok) => {
    const v = document.querySelector(".review video");
    const ready = () => (v.buffered.length === 1 && v.buffered.end(0) >= v.duration - 0.05 ? ok() : setTimeout(ready, 100));
    v.preload = "auto";
    if (v.readyState >= 4) ready();
    else v.addEventListener("canplaythrough", ready, { once: true });
    v.load();
  }));
  await p.evaluate((t) => new Promise((ok) => {
    const v = document.querySelector(".review video");
    v.addEventListener("seeked", ok, { once: true });
    v.currentTime = t;
  }), t);
}

try {
  // The chat first: opening the editor tells the page's agent so in the chat, at the time it happens.
  for (const theme of ["light", "dark"]) {
    for (const [width, height] of widths) {
      const context = await browser.newContext({ viewport: { width, height }, colorScheme: theme, deviceScaleFactor: 1 });
      await context.addCookies([{ name: "pages_session", value: "demo-session", domain: host, path: "/" }]);
      const p = await context.newPage();
      p.setDefaultTimeout(20000);
      await chatShots(p, theme, width);
      await reviewShots(p, theme, width);
      await context.close();
    }
  }
  for (const theme of ["light", "dark"]) {
    for (const [width, height] of widths) {
      const context = await browser.newContext({ viewport: { width, height }, colorScheme: theme, deviceScaleFactor: 1 });
      await context.addCookies([{ name: "pages_session", value: "demo-session", domain: host, path: "/" }]);
      const p = await context.newPage();
      p.setDefaultTimeout(20000);
      // A page of audio lines, a column of labelled players (sc-12387), each showing its length once it's read it, and a
      // video line showing its first frame.
      await p.goto(base + "/demo/2026-11-26-narration-voices/", { waitUntil: "load" });
      await settleVideos(p);
      await p.waitForFunction(() => [...document.querySelectorAll("audio")].every((a) => a.readyState >= 1));
      await shot(p, "media", theme, width);
      await p.goto(base + page, { waitUntil: "load" });
      await shot(p, "page", theme, width);
      // The Share pane, with its end dates as segmented controls (sc-11058), where this demo offers sharing.
      if (await p.locator(".share-toggle").count()) {
        // The demo has no control plane to share through, so the pane is given made-up state: a page shared with one
        // person, with no end date, and the person free to share it further.
        await p.route("**/_/share/**", (r) =>
          r.request().method() === "GET"
            ? r.fulfill({
                json: {
                  shared: false, canShare: true, mine: false, link: true, untrusted: false, maxDays: 30,
                  people: {
                    mayShare: true,
                    shares: [{ id: "s1", handle: "robin", name: "Robin Hale", by: "sam", at: "2026-11-28T09:00:00Z", until: null, chat: false, edit: false }],
                  },
                },
              })
            : r.continue(),
        );
        await p.click(".share-toggle");
        await p.waitForSelector(".share-pane[open]");
        // The pane reads its state as it opens: wait for the made-up person, or the shot can beat the answer.
        await p.waitForSelector(".person-list .person-item");
        await p.evaluate(() => document.activeElement?.blur());
        await shot(p, "share", theme, width, false);
        await p.click(".share-close");
        await p.unroute("**/_/share/**");
        // Off the page: the next shot's links would wear their hover colour under a mouse left on the close button.
        await p.mouse.move(0, 0);
      } else {
        console.error(`pages-share-${theme}-${width}: this demo offers no sharing, so no shot`);
      }
      await p.goto(`${base}/_/history${page}`, { waitUntil: "load" });
      await shot(p, "history", theme, width);
      await p.goto(`${base}/_/history${page}3/`, { waitUntil: "load" });
      await shot(p, "version", theme, width);
      // The editor: the cursor's line highlight and the caret hidden, so the shot doesn't depend on timing.
      await p.goto(`${base}${page}?edit=1`, { waitUntil: "load" });
      await p.waitForSelector(".editor .cm-content");
      await p.waitForSelector(".editor-preview h1", { state: "attached" });
      await steady(p);
      await shot(p, "edit", theme, width, false);
      if (width < 600) {
        await p.click('[data-view="preview"]');
        await shot(p, "edit-preview", theme, width, false);
        await p.click('[data-view="source"]');
      }
      await p.click(".editor-cancel");
      await context.close();
    }
  }
  // A change on disk while someone edits: the banner, and the change it shows. After every other shot, since each
  // change adds a version to the page's history.
  if (vault) {
    const before = readFileSync(file, "utf8");
    for (const theme of ["light", "dark"]) {
      for (const [width, height] of widths) {
        const context = await browser.newContext({ viewport: { width, height }, colorScheme: theme, deviceScaleFactor: 1 });
        await context.addCookies([{ name: "pages_session", value: "demo-session", domain: host, path: "/" }]);
        const p = await context.newPage();
        p.setDefaultTimeout(20000);
        try {
          await p.goto(`${base}${page}?edit=1`, { waitUntil: "load" });
          await p.waitForSelector(".editor-preview h1", { state: "attached" });
          await p.waitForTimeout(1000); // the previous run's restored file has reached the page
          writeFileSync(file, before.replace("Ready for review.", "Ready for review: two fixes left."));
          await p.waitForSelector(".editor-banner:not([hidden])", { timeout: 15000 });
          await p.click(".editor-theirs");
          await p.waitForSelector(".editor-theirs-diff:not([hidden]) .diff");
          await steady(p);
          await shot(p, "edit-changed", theme, width, false);
        } catch (e) {
          // One missing shot shows as removed in VisualCI; the rest of the run still goes out.
          console.error(`pages-edit-changed-${theme}-${width}: ${e.message.split("\n")[0]}`);
        } finally {
          writeFileSync(file, before);
        }
        await context.close();
      }
    }
  }
  // What's wider than a phone (sc-13292): a six-column table, a long line of code and a long address. The page never
  // moves sideways; the table and the code each scroll sideways inside themselves, and the address wraps. Written last,
  // so no other shot shows the extra page.
  if (vault) {
    const dir = `${vault}/demo/2026-12-17-wide`;
    mkdirSync(dir, { recursive: true });
    const row = "| Turns a meeting's notes into tasks for each person there | Medium: calendar access and a summary | Teams of 5 to 50 who meet daily | $12 a seat | Strong: three asked this month | Two do part of it |";
    writeFileSync(`${dir}/index.md`, [
      "---", "session: qa@build-server", "---", "", "# Idea shortlist", "", "Four ideas, side by side.", "",
      "| Idea | Effort | Who it's for | Price | Demand | Others |", "| --- | --- | --- | --- | --- | --- |", row, row, row, row, "",
      "```", "const shortlist = ideas.filter((idea) => idea.demand >= threshold && idea.effort <= budget).map(score);", "```", "",
      "Sources: https://example.com/research/2026/12/a-very-long-address-with-no-spaces-in-it-at-all-for-the-wrap", "",
    ].join("\n"));
    for (const theme of ["light", "dark"]) {
      for (const [width, height] of widths) {
        const context = await browser.newContext({ viewport: { width, height }, colorScheme: theme, deviceScaleFactor: 1 });
        await context.addCookies([{ name: "pages_session", value: "demo-session", domain: host, path: "/" }]);
        const p = await context.newPage();
        p.setDefaultTimeout(20000);
        await p.goto(`${base}/demo/2026-12-17-wide/`, { waitUntil: "load" });
        await p.waitForSelector(".prose table");
        const m = await p.evaluate(() => {
          const box = (e) => ({ client: e.clientWidth, scroll: e.scrollWidth, right: Math.round(e.getBoundingClientRect().right) });
          const wide = (e) => [...e.querySelectorAll("*")].some((c) => c.getBoundingClientRect().right > innerWidth + 1 && !c.closest("table, pre"));
          return {
            inner: innerWidth, page: document.documentElement.scrollWidth, body: document.body.scrollWidth,
            table: box(document.querySelector(".prose table")), pre: box(document.querySelector(".prose pre")),
            beyond: wide(document.querySelector(".prose")),
          };
        });
        const at = `pages-wide-${theme}-${width}`;
        if (m.page > m.inner || m.body > m.inner) throw new Error(`${at}: the page is wider than the window (${JSON.stringify(m)})`);
        if (m.table.right > m.inner || m.pre.right > m.inner) throw new Error(`${at}: the table or code reaches past the window (${JSON.stringify(m)})`);
        if (m.beyond) throw new Error(`${at}: something besides the table and code reaches past the window (${JSON.stringify(m)})`);
        if (width < 600) {
          if (!(m.table.scroll > m.table.client)) throw new Error(`${at}: the table doesn't scroll sideways (${JSON.stringify(m)})`);
          if (!(m.pre.scroll > m.pre.client)) throw new Error(`${at}: the code doesn't scroll sideways (${JSON.stringify(m)})`);
          // A swipe moves it: scrolled as a finger would, it shows its far side.
          const moved = await p.evaluate(() => { const t = document.querySelector(".prose table"); t.scrollLeft = 120; return t.scrollLeft; });
          if (moved < 100) throw new Error(`${at}: the table didn't move when scrolled (${moved})`);
          await p.evaluate(() => { document.querySelector(".prose table").scrollLeft = 0; });
        }
        await shot(p, "wide", theme, width);
        await context.close();
      }
    }
  }
} finally {
  await browser.close();
}
