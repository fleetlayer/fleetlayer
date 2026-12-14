// The Chrome Web Store's pictures of Fleetlayer for Chrome (apps/chrome/store/listing.md), made from the dashboard's
// frozen demo, so a change to the panel's chat reaches the listing with one run and VisualCI shows it first:
//
//   node scripts/screenshots/chrome-store.mjs [base URL] [out dir]
//
// - chat.png (1280x800): a browser window with the agent's tab group on a made-up hosting console, and deploy@edge's
//   chat in the side panel with the step it asked the person to do.
// - marquee.png (1400x560): the promo tile, "Share your browser with your AI agents." beside the same panel.
//
// Light only, as the listing asks. The panel is the dashboard's own session page as the side panel frames it
// (X-Fleetlayer-Panel), at its size in Chrome. The window around it is drawn here: Chrome's own parts (tabs, address
// bar, the side panel's header) can't be screenshotted from a page. Each picture is drawn at 2x and scaled down in
// the browser, with Fleetlayer's own fonts. Run against a demo whose questions nobody has answered yet: take.mjs
// answers some. The setup screen (2-setup) is the extension's own page and isn't made here.
//
// Writes <out>/chrome-store/chat-light.png and marquee-light.png. PLAYWRIGHT_MODULE and CHROMIUM_PATH as take.mjs.
import { mkdirSync, readFileSync } from "node:fs";

const base = process.argv[2] ?? "http://127.0.0.1:7690";
const out = `${process.argv[3] ?? "screenshots"}/chrome-store`;
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? "playwright");
mkdirSync(out, { recursive: true });

// The side panel in Chrome: 420 wide, below the window's 80 px of tabs and address bar and the panel's 40 px header.
const PANEL = { width: 420, height: 680 };
const SESSION = "/sessions/edge/f4e2";
const icon = `data:image/png;base64,${readFileSync(new URL("../../apps/chrome/icons/icon-32.png", import.meta.url)).toString("base64")}`;

const fail = (why) => {
  console.error(`chrome-store: ${why}`);
  process.exit(1);
};

const browser = await chromium.launch(process.env.CHROMIUM_PATH ? { executablePath: process.env.CHROMIUM_PATH } : {});
const context = (viewport, extra = {}) =>
  browser.newContext({ viewport, deviceScaleFactor: 2, colorScheme: "light", locale: "en-US", timezoneId: "UTC", reducedMotion: "reduce", ...extra });

// 1. The panel: the session's page as the side panel shows it, scrolled to its newest message.
const panelContext = await context(PANEL, { extraHTTPHeaders: { "X-Fleetlayer-Panel": "1" } });
const panelPage = await panelContext.newPage();
panelPage.on("pageerror", (e) => fail(`a script error in the panel: ${e.message}`));
await panelPage.goto(base + SESSION, { waitUntil: "networkidle" });
await panelPage.locator("body.framed").waitFor();
await panelPage.getByText("Add a deploy key for edge").first().waitFor();
await panelPage.waitForFunction(() => {
  const chat = document.querySelector(".chat-scroll");
  return chat && document.fonts.status === "loaded" && [...document.images].every((i) => i.complete) &&
    chat.scrollTop + chat.clientHeight >= chat.scrollHeight - 2;
}, null, { timeout: 5000 }).catch(() => fail("the panel's chat didn't settle at its newest message"));
const status = await panelPage.locator(".session-title .summary").first().innerText();
if (!status.includes("Needs you")) fail(`deploy@edge's status line doesn't say it needs you: ${status}`);
const panel = `data:image/png;base64,${(await panelPage.screenshot({ animations: "disabled" })).toString("base64")}`;
await panelContext.close();

// The pictures are drawn on the dashboard's own origin, so its fonts load as on any of its pages.
const fonts = "";
const FACES = `
  @font-face { font-family: "Inter"; font-weight: 100 900; src: url("${base}/_/fonts/inter.woff2") format("woff2"); }
  @font-face { font-family: "Space Grotesk"; font-weight: 300 700; src: url("${base}/_/fonts/space-grotesk.woff2") format("woff2"); }
  @font-face { font-family: "JetBrains Mono"; font-weight: 100 800; src: url("${base}/_/fonts/jetbrains-mono.woff2") format("woff2"); }
  * { box-sizing: border-box; margin: 0; padding: 0; }
  body { font-family: "Inter"; color: #1b1f24; -webkit-font-smoothing: antialiased; }`;

// The side panel as Chrome draws it: its header (the extension's icon and name, a close button), then the page.
const sidePanel = (close) => `
  <div class="sp-head"><img src="${icon}" alt=""><b>Fleetlayer</b>${close ? '<span class="sp-x">✕</span>' : ""}</div>
  <img class="sp-page" src="${panel}" alt="">`;
const SIDE_PANEL_CSS = `
  .sp-head { height: 40px; display: flex; align-items: center; gap: 8px; padding: 0 12px; background: #fff; font-size: 14px; }
  .sp-head img { width: 16px; height: 16px; }
  .sp-head b { font-weight: 500; flex: 1; }
  .sp-x { color: #5f6368; font-size: 15px; }
  .sp-page { display: block; width: ${PANEL.width}px; height: ${PANEL.height}px; }`;

const CHAT = `<!doctype html><html><head><meta charset="utf-8">${fonts}<style>${FACES}${SIDE_PANEL_CSS}
  body { width: 1280px; height: 800px; overflow: hidden; background: #fff; }
  .tabs { height: 40px; background: #dee1e6; display: flex; align-items: flex-end; gap: 6px; padding: 0 8px; }
  .group { align-self: center; height: 22px; padding: 0 9px; border-radius: 7px; color: #fff; font-size: 13px; font-weight: 600; display: flex; align-items: center; }
  .tab { height: 34px; width: 232px; white-space: nowrap; overflow: hidden; display: flex; align-items: center; gap: 10px; padding: 0 12px; font-size: 13px; color: #3c4043; border-radius: 10px 10px 0 0; }
  .tab.on { background: #fff; color: #1b1f24; box-shadow: inset 0 -2px 0 #1a73e8; }
  .fav { width: 16px; height: 16px; border-radius: 4px; flex: none; }
  .bar { height: 40px; display: flex; align-items: center; gap: 18px; padding: 0 12px 0 14px; border-bottom: 1px solid #dadce0; color: #5f6368; font-size: 17px; }
  .url { flex: 1; height: 30px; border-radius: 15px; background: #f1f3f4; display: flex; align-items: center; padding: 0 14px; font-size: 14px; color: #3c4043; }
  .ext { width: 20px; height: 20px; }
  .main { display: flex; height: 720px; }
  .site { flex: 1; padding: 36px 44px; background: #fff; }
  .site h1 { font-family: "Space Grotesk"; font-weight: 600; font-size: 25px; }
  .site .sub { color: #5f6368; font-size: 14.5px; margin: 6px 0 22px; }
  .card { border: 1px solid #dadce0; border-radius: 10px; padding: 18px 20px; margin-bottom: 16px; }
  .card h2 { font-size: 15.5px; font-weight: 600; margin-bottom: 12px; }
  .card label { display: block; font-size: 13.5px; color: #5f6368; margin: 0 0 6px; }
  .field { border: 1px solid #dadce0; border-radius: 8px; padding: 9px 12px; font-size: 14px; margin-bottom: 14px; }
  .field.key { height: 84px; border: 2px solid #1a73e8; font-family: "JetBrains Mono"; font-size: 12px; color: #3c4043; }
  .btn { display: inline-block; background: #1a73e8; color: #fff; border-radius: 8px; padding: 8px 16px; font-size: 14px; font-weight: 600; }
  .row { display: flex; justify-content: space-between; padding: 10px 0; font-size: 14px; border-top: 1px solid #ececec; }
  .row:first-of-type { border-top: 0; }
  .row span:last-child { color: #5f6368; }
  .side { width: ${PANEL.width}px; border-left: 1px solid #dadce0; }
</style></head><body>
  <div class="tabs">
    <span class="group" style="background:#1a73e8">deploy</span>
    <div class="tab on"><span class="fav" style="background:#1a73e8"></span>Deploy keys · Acme Hosting</div>
    <span class="group" style="background:#188038">docs</span>
    <span class="group" style="background:#e8710a">billing-bugfix</span>
    <div class="tab"><span class="fav" style="background:#5f6368"></span>Inbox</div>
  </div>
  <div class="bar"><span>←</span><span>→</span><span>↻</span>
    <div class="url">console.acme-hosting.example/servers/edge/deploy-keys</div><img class="ext" src="${icon}" alt=""></div>
  <div class="main">
    <div class="site">
      <h1>Deploy keys</h1><p class="sub">Server edge · 2 vCPU · Frankfurt</p>
      <div class="card"><h2>Add a deploy key</h2>
        <label>Name</label><div class="field">edge rollout</div>
        <label>Public key</label><div class="field key">ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIK3mQ7vX9pL2rT8wYfE5nB1cD4hJ6kZ0sA7uV3xR9qW deploy@edge</div>
        <span class="btn">Add key</span></div>
      <div class="card"><h2>Keys</h2>
        <div class="row"><span>ci</span><span>Added 3 Nov</span></div>
        <div class="row"><span>backup</span><span>Added 12 Oct</span></div></div>
    </div>
    <div class="side">${sidePanel(true)}</div>
  </div>
</body></html>`;

const MARQUEE = `<!doctype html><html><head><meta charset="utf-8">${fonts}<style>${FACES}${SIDE_PANEL_CSS}
  body { width: 1400px; height: 560px; overflow: hidden; background: #f5f6f9; position: relative; }
  .copy { position: absolute; left: 96px; top: 152px; width: 640px; }
  .brand { display: flex; align-items: center; gap: 14px; font-family: "Space Grotesk"; font-weight: 500; font-size: 23px; }
  .brand img { width: 34px; height: 34px; }
  h1 { font-family: "Space Grotesk"; font-weight: 600; font-size: 60px; line-height: 1.12; letter-spacing: -0.5px; margin: 34px 0 26px; }
  .tag { font-size: 23px; color: #4b5563; }
  .frame { position: absolute; left: 880px; top: 64px; width: ${PANEL.width}px; border: 1px solid #dadce0; border-radius: 22px;
    overflow: hidden; background: #fff; box-shadow: 0 24px 60px rgba(17, 24, 39, .12); }
  .frame .sp-head { border-bottom: 1px solid #ececec; }
</style></head><body>
  <div class="copy"><div class="brand"><img src="${icon}" alt="">Fleetlayer for Chrome</div>
    <h1>Share your browser with your AI agents.</h1>
    <p class="tag">Chat with your agents right in the browser.</p></div>
  <div class="frame">${sidePanel(false)}</div>
</body></html>`;

// Draws `html` at 2x on the dashboard's origin, then scales the picture down to `size` in the browser.
async function picture(name, html, size) {
  const ctx = await context(size);
  const page = await ctx.newPage();
  const at = `${base}/_/chrome-store-${name}`;
  await page.route(at, (route) => route.fulfill({ contentType: "text/html", body: html }));
  await page.goto(at, { waitUntil: "load" });
  await page.evaluate(() => document.fonts.ready);
  const faces = await page.evaluate(() => [...document.fonts].filter((f) => f.status === "loaded").map((f) => f.family));
  for (const f of ["Inter", "Space Grotesk"]) if (!faces.includes(f)) fail(`${name}: the ${f} font didn't load (${faces})`);
  const big = (await page.screenshot({ animations: "disabled" })).toString("base64");
  await ctx.close();
  const small = await browser.newContext({ viewport: size, deviceScaleFactor: 1 });
  const p = await small.newPage();
  await p.setContent(`<body style="margin:0"><img style="display:block;width:${size.width}px;height:${size.height}px" src="data:image/png;base64,${big}">`);
  await p.locator("img").evaluate((i) => i.decode());
  await p.screenshot({ path: `${out}/${name}-light.png` });
  await small.close();
}

await picture("chat", CHAT, { width: 1280, height: 800 });
await picture("marquee", MARQUEE, { width: 1400, height: 560 });
await browser.close();
console.log(`chrome-store: ${out}/chat-light.png and marquee-light.png`);
