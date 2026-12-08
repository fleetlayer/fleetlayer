// End-to-end check of the Fleetlayer extension with the real Playwright MCP server, as Fleetlayer's browser tool runs
// it: Chromium with the built extension (under Xvfb), `@playwright/mcp --extension --session-name …` on stdio with the
// extension's token, a page opened and read through it, and the session's tab group named after it. Then screenshots
// of the extension's pages, light and dark. With a dashboard (DASHBOARD_URL, `fleetlayer-dashboard demo`), the side
// panel too: the agent's tab opens its session's page there, framed, with the step it asked the person to do. Run by
// tests/run.sh inside Playwright's Docker image; never on a laptop or a small VM.
import { spawn } from 'node:child_process';
import { mkdirSync, writeFileSync, chmodSync } from 'node:fs';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { setTimeout as sleep } from 'node:timers/promises';

const require = createRequire(process.env.TEST_DEPS + '/');
const { chromium } = require('playwright');

const EXT = process.env.EXT_DIR;
const SHOTS = process.env.SHOTS_DIR;
const ID = 'mmlmfjhmonkocbjadbfplnigmagldckm';
// The demo dashboard's session with a step waiting for the person (deploy@edge, a "Deploy key" Done question).
const SESSION = 'deploy';
const ADDRESS = 'deploy@edge';
const DASHBOARD = process.env.DASHBOARD_URL;
const PROFILE = '/tmp/chrome-profile';
mkdirSync(SHOTS, { recursive: true });

function check(ok, what) {
  if (!ok)
    throw new Error(`FAILED: ${what}`);
  console.log(`ok - ${what}`);
}

// The browser Playwright MCP opens: one Chromium for the test's profile, with the extension loaded. A second start
// hands its address to the running one, as a person's Chrome does.
const opener = '/tmp/open-chrome';
// Like the node's bridge, it adds the session the connection is for to the connect page's address.
writeFileSync(opener, `#!/bin/bash
args=("$@")
last=\${#args[@]}
if [ "$last" -gt 0 ] && [[ "\${args[$last-1]}" == chrome-extension://*connect.html* ]]; then
  args[$last-1]="\${args[$last-1]}&fleetlayerSession=${encodeURIComponent(ADDRESS)}"
fi
exec "${chromium.executablePath()}" --user-data-dir=${PROFILE} --no-first-run --no-default-browser-check \\
  --no-sandbox --disable-gpu --remote-debugging-port=9222 \\
  --disable-extensions-except=${EXT} --load-extension=${EXT} "\${args[@]}"
`);
chmodSync(opener, 0o755);

// A page for the agent to read, and a site that keeps a SameSite=Strict sign-in cookie, as the dashboard does.
const site = createServer((req, res) => {
  res.setHeader('content-type', 'text/html');
  if (req.url === '/sign-in') {
    res.setHeader('set-cookie', 'signed_in=yes; Path=/; HttpOnly; SameSite=Strict');
    res.end('signed in');
    return;
  }
  if (req.url === '/framed') {
    res.setHeader('content-security-policy', `frame-ancestors chrome-extension://${ID}`);
    res.end(`<p id="cookie">${req.headers.cookie ?? 'none'}</p>`);
    return;
  }
  res.end('<!doctype html><title>Payment method</title><h1>Add a payment method</h1><p>Card ending 4242</p>');
});
await new Promise(r => site.listen(8123, '127.0.0.1', r));

const browserProcess = spawn(opener, ['about:blank'], { stdio: 'ignore', detached: true });
let browser;
for (let i = 0; i < 50 && !browser; i++) {
  browser = await chromium.connectOverCDP('http://127.0.0.1:9222').catch(() => undefined);
  if (!browser)
    await sleep(200);
}
check(!!browser, 'Chromium starts with the extension');
const context = browser.contexts()[0];

async function extensionPage(path, size = { width: 900, height: 760 }) {
  const page = await context.newPage();
  await page.setViewportSize(size);
  await page.goto(`chrome-extension://${ID}/${path}`);
  return page;
}

async function shoot(page, name, fullPage = true) {
  for (const scheme of ['light', 'dark']) {
    await page.emulateMedia({ colorScheme: scheme });
    await page.evaluate(() => document.fonts.ready);
    await sleep(300);
    await page.screenshot({ path: `${SHOTS}/${name}-${scheme}.png`, fullPage });
  }
}

// The side panel's size in Chrome, about.
const PANEL = { width: 420, height: 820 };

// The manage page: no agents yet, and the token.
const manage = await extensionPage('manage.html');
check((await manage.title()) === 'Fleetlayer', 'the manage page is titled Fleetlayer');
await manage.getByText('No agents are using this browser').waitFor();
const fontsLoaded = await manage.evaluate(async () => {
  await document.fonts.ready;
  return document.fonts.check('16px "Inter Variable"');
});
check(fontsLoaded, "the pages use Fleetlayer's fonts");
const code = await manage.locator('.auth-token-code').textContent();
const token = code.split('=')[1];
check(!!token, 'the manage page shows a token');
await shoot(manage, 'manage-empty');

// The connect page, as a person sees it without a token.
const connectUrl = `connect.html?mcpRelayUrl=${encodeURIComponent('ws://127.0.0.1:9/extension/x')}` +
  `&client=${encodeURIComponent(JSON.stringify({ name: 'claude-code' }))}&protocolVersion=3` +
  `&tabGroupTitle=${encodeURIComponent('fleetlayer docs')}`;
const connect = await extensionPage(connectUrl);
await connect.getByText('fleetlayer docs wants to use this browser.').waitFor();
await shoot(connect, 'connect');
await connect.close();

// The MCP server, as the node runs it for one session.
const mcp = spawn('node', [process.env.TEST_DEPS + '/@playwright/mcp/cli.js', '--extension', '--background',
  '--session-name', SESSION], {
  env: { ...process.env, PLAYWRIGHT_MCP_EXECUTABLE_PATH: opener, PLAYWRIGHT_MCP_EXTENSION_TOKEN: token },
  stdio: ['pipe', 'pipe', 'inherit'],
});
let buffered = '';
const waiting = new Map();
mcp.stdout.on('data', chunk => {
  buffered += chunk;
  let i;
  while ((i = buffered.indexOf('\n')) >= 0) {
    const line = buffered.slice(0, i);
    buffered = buffered.slice(i + 1);
    const message = JSON.parse(line);
    waiting.get(message.id)?.(message);
  }
});
let lastId = 0;
function rpc(method, params) {
  const id = ++lastId;
  mcp.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`${method} timed out`)), 60_000);
    waiting.set(id, message => { clearTimeout(timer); resolve(message); });
  });
}
await rpc('initialize', { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'claude-code', version: '1' } });
mcp.stdin.write(JSON.stringify({ jsonrpc: '2.0', method: 'notifications/initialized' }) + '\n');

const navigated = await rpc('tools/call', { name: 'browser_navigate', arguments: { url: 'http://127.0.0.1:8123/' } });
const text = JSON.stringify(navigated.result ?? navigated.error);
check(!navigated.error && !navigated.result?.isError, `the agent opens a page through the extension (${text.slice(0, 120)})`);
const snapshot = await rpc('tools/call', { name: 'browser_snapshot', arguments: {} });
check(JSON.stringify(snapshot.result).includes('Card ending 4242'), 'the agent reads the page');

// The agent's tab is in a tab group named after its session.
const groups = await manage.evaluate(() => chrome.tabGroups.query({}));
check(groups.some(g => g.title === SESSION), `its tab group is named "${SESSION}" (${groups.map(g => g.title).join(', ')})`);

await manage.reload();
await manage.getByText(SESSION, { exact: true }).waitFor();
check(true, 'the manage page lists the agent by its session name');
await shoot(manage, 'manage-agent');

// The panel: which session a tab is, from the node's word.
const [agentTab] = await manage.evaluate(() => chrome.tabs.query({ url: 'http://127.0.0.1:8123/*' }));
const ask = tabId => manage.evaluate(id => chrome.runtime.sendMessage({ type: 'tabContext', tabId: id }), tabId);
const agentContext = await ask(agentTab.id);
check(agentContext.session === ADDRESS && agentContext.connected, `the agent's tab is ${ADDRESS}'s (${JSON.stringify(agentContext)})`);
const manageTab = await manage.evaluate(() => chrome.tabs.getCurrent());
check(!(await ask(manageTab.id)).session, "a tab of the person's own is no agent's");

// A cookie the person's sign-in set in a tab reaches a page framed in the extension, SameSite=Strict and all.
const signIn = await context.newPage();
await signIn.goto('http://127.0.0.1:8123/sign-in');
await signIn.close();
const own = await extensionPage(`panel.html?tab=${manageTab.id}`, PANEL);
await own.evaluate(() => {
  const frame = document.createElement('iframe');
  frame.src = 'http://127.0.0.1:8123/framed';
  document.body.append(frame);
});
const cookieFrame = await (async () => {
  for (let i = 0; i < 50; i++) {
    const f = own.frames().find(f => f.url().endsWith('/framed'));
    if (f) return f;
    await sleep(100);
  }
})();
check((await cookieFrame.locator('#cookie').textContent()) === 'signed_in=yes', "a SameSite=Strict sign-in reaches the panel's frame");
await own.close();

if (DASHBOARD) {
  // First run: the dashboard's address, once.
  const first = await extensionPage(`panel.html?tab=${agentTab.id}`, PANEL);
  await first.getByText('Chat with your agents beside their tabs').waitFor();
  await shoot(first, 'panel-first-run', false);
  await first.getByLabel("Your Fleetlayer dashboard's address").fill('my dashboard');
  await first.getByRole('button', { name: 'Connect' }).click();
  await first.getByRole('alert').waitFor();
  await first.getByLabel("Your Fleetlayer dashboard's address").fill(DASHBOARD + '/sessions');
  await first.getByRole('button', { name: 'Connect' }).click();
  const stored = await first.evaluate(() => chrome.storage.local.get('dashboardUrl'));
  check(stored.dashboardUrl === new URL(DASHBOARD).origin, `the panel keeps the dashboard's address, its origin only (${stored.dashboardUrl})`);

  // The agent's tab: its chat, with the step it's waiting on the person for.
  for (let i = 0; i < 100 && !first.frames().some(f => f.url().includes('/sessions/edge/f4e2')); i++)
    await sleep(100);
  const frame = first.frames().find(f => f.url().includes('/sessions/edge/f4e2'));
  check(!!frame, `the panel opens ${ADDRESS}'s page (${first.frames().map(f => f.url()).join(', ')})`);
  await frame.locator('body.framed').waitFor();
  await frame.getByText('Deploy key').first().waitFor();
  check(true, "the agent's step to do is in the panel, with its Done");
  check(await frame.locator('.side').isHidden(), 'the framed page has no sidebar');
  await shoot(first, 'panel-chat', false);
  await first.close();

  // A tab that isn't an agent's.
  const other = await extensionPage(`panel.html?tab=${manageTab.id}`, PANEL);
  await other.getByText("This tab isn't an agent's").waitFor();
  await shoot(other, 'panel-not-an-agent', false);
  await other.close();
}

// Once the agent has gone, its tabs are still its own: the person can still tell it something.
mcp.kill();
for (let i = 0; i < 50 && (await ask(agentTab.id)).connected; i++)
  await sleep(100);
const after = await ask(agentTab.id);
check(after.session === ADDRESS && !after.connected, `its grey group is still ${ADDRESS}'s (${JSON.stringify(after)})`);

await browser.close().catch(() => {});
try { process.kill(-browserProcess.pid); } catch {}
site.close();
console.log('all checks passed');
process.exit(0);
