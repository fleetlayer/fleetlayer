// End-to-end check of the Fleetlayer extension with the real Playwright MCP server, as Fleetlayer's browser tool runs
// it: Chromium with the built extension (under Xvfb), `@playwright/mcp --extension --session-name …` on stdio with the
// extension's token, a page opened and read through it, and the session's tab group with the session's name. Then screenshots
// of the extension's pages, light and dark. With a dashboard (DASHBOARD_URL, `fleetlayer-dashboard demo`), the side
// panel too: the agent's tab opens its session's page there, framed, with the step it asked the person to do. Run by
// tests/run.sh inside Playwright's Docker image; never on a laptop or a small VM.
import { spawn } from 'node:child_process';
import { mkdirSync, writeFileSync, chmodSync, cpSync, readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { setTimeout as sleep } from 'node:timers/promises';

const require = createRequire(process.env.TEST_DEPS + '/');
const { chromium } = require('playwright');

// The extension asks for no site at install, only for the dashboard's when the person clicks Connect (sc-12415). A
// test can't click Chrome's prompt, so this copy has the access Connect asks for already granted: localhost's, where
// the dashboard and the signed-in site are reached. The agents' pages stay on 127.0.0.1, a site the extension can't
// reach, so the agent checks show the debugger needs no site access.
const EXT = '/tmp/ext-under-test';
cpSync(process.env.EXT_DIR, EXT, { recursive: true });
{
  const manifest = JSON.parse(readFileSync(`${EXT}/manifest.json`, 'utf8'));
  if (manifest.host_permissions)
    throw new Error('the extension asks for sites at install; it should ask only for the dashboard, on Connect');
  manifest.host_permissions = ['http://localhost/*'];
  writeFileSync(`${EXT}/manifest.json`, JSON.stringify(manifest));
}
const SHOTS = process.env.SHOTS_DIR;
const ID = 'mmlmfjhmonkocbjadbfplnigmagldckm';
// The demo dashboard's session with a step waiting for the person (deploy@edge, a "Deploy key" Done question).
const SESSION = 'deploy';
const ADDRESS = 'deploy@edge';
const DASHBOARD = process.env.DASHBOARD_URL?.replace('//127.0.0.1:', '//localhost:');
const PROFILE = '/tmp/chrome-profile';
mkdirSync(SHOTS, { recursive: true });

// Another extension with a page other sites may frame, as a password manager's: its frame in an agent's tab makes
// Chrome take the tab's debugger away until the frame goes.
const OTHER = '/tmp/other-extension';
mkdirSync(OTHER, { recursive: true });
writeFileSync(`${OTHER}/manifest.json`, JSON.stringify({
  manifest_version: 3, name: 'Other', version: '1',
  background: { service_worker: 'sw.js' },
  web_accessible_resources: [{ resources: ['frame.html'], matches: ['<all_urls>'] }],
}));
writeFileSync(`${OTHER}/sw.js`, '');
writeFileSync(`${OTHER}/frame.html`, '<!doctype html><p>Fill</p>');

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
  args[$last-1]="\${args[$last-1]}&fleetlayerSession=\${TEST_SESSION_ADDRESS:-${encodeURIComponent(ADDRESS)}}"
fi
exec "${chromium.executablePath()}" --user-data-dir=${PROFILE} --no-first-run --no-default-browser-check \\
  --no-sandbox --disable-gpu --remote-debugging-port=9222 \\
  --disable-extensions-except=${EXT},${OTHER} --load-extension=${EXT},${OTHER} "\${args[@]}"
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
  // A page that keeps its main thread busy a moment after it loads, as a heavy app (YouTube Studio) can.
  if (req.url === '/busy') {
    res.end('<!doctype html><title>Busy</title><h1>Busy</h1><script>setTimeout(() => { const t = Date.now(); while (Date.now() - t < 90000); }, 1500)</script>');
    return;
  }
  if (req.url.startsWith('/shop')) {
    res.end('<!doctype html><title>Checkout</title><h1>Checkout</h1><p>Order 1001</p>');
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
    // The token is new on every run: a made-up one of its length takes its place in a shot.
    await page.evaluate(() => document.querySelectorAll('.auth-token-code').forEach(code => {
      code.textContent = 'example-token-'.padEnd(43, '0');
    }));
    // Spinners and skeletons hold their first frame, so a shot is the same on every run.
    await page.screenshot({ path: `${SHOTS}/${name}-${scheme}.png`, fullPage, animations: 'disabled' });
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
const token = code.trim();
check(/^[A-Za-z0-9_-]{40,}$/.test(token), 'the manage page shows the bare token');
check(!/playwright/i.test(await manage.locator('body').innerText()), "the manage page doesn't say Playwright");
await shoot(manage, 'manage-empty');

// A fresh install's panel leads with setup: the browser tool's token, with Copy, then the dashboard's address.
const setup = await extensionPage('panel.html', PANEL);
await setup.getByRole('heading', { name: 'Set up Fleetlayer for Chrome' }).waitFor();
check((await setup.getByLabel('Browser tool token').textContent()) === token, 'a fresh panel shows the token first');
await setup.evaluate(() => {
  navigator.clipboard.writeText = async text => { window.copied = text; };
});
await shoot(setup, 'panel-setup', false);
const copyBox = await setup.getByRole('button', { name: 'Copy' }).boundingBox();
await setup.getByRole('button', { name: 'Copy' }).click();
await setup.getByRole('button', { name: 'Copied' }).waitFor();
check((await setup.evaluate(() => window.copied)) === token, 'Copy copies exactly what the token file holds');
const copiedBox = await setup.getByRole('button', { name: 'Copied' }).boundingBox();
check(JSON.stringify(copyBox) === JSON.stringify(copiedBox), 'Copied keeps the button its size');
await setup.getByRole('button', { name: 'Copy', exact: true }).waitFor({ timeout: 3000 });
check(true, 'Copied turns back into Copy after a moment');
check(await setup.evaluate(() => document.activeElement?.id !== 'dashboard'), "the first run doesn't focus the dashboard's field");
check(!/playwright/i.test(await setup.locator('body').innerText()), "the panel doesn't say Playwright");
await setup.close();

// The connect page, as a person sees it without a token.
const connectUrl = `connect.html?mcpRelayUrl=${encodeURIComponent('ws://127.0.0.1:9/extension/x')}` +
  `&client=${encodeURIComponent(JSON.stringify({ name: 'claude-code' }))}&protocolVersion=3` +
  `&tabGroupTitle=${encodeURIComponent('fleetlayer docs')}`;
const connect = await extensionPage(connectUrl);
await connect.getByText('fleetlayer docs wants to use this browser.').waitFor();
await shoot(connect, 'connect');
await connect.close();

// The MCP server, as the node runs it for one session.
function startMcp(name = SESSION, address = ADDRESS) {
  const proc = spawn('node', [process.env.TEST_DEPS + '/@playwright/mcp/cli.js', '--extension', '--background',
    '--session-name', name], {
    env: { ...process.env, PLAYWRIGHT_MCP_EXECUTABLE_PATH: opener, PLAYWRIGHT_MCP_EXTENSION_TOKEN: token,
      TEST_SESSION_ADDRESS: encodeURIComponent(address) },
    stdio: ['pipe', 'pipe', 'inherit'],
  });
  let buffered = '';
  const waiting = new Map();
  proc.stdout.on('data', chunk => {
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
  const rpc = (method, params) => {
    const id = ++lastId;
    proc.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`${method} timed out`)), 60_000);
      waiting.set(id, message => { clearTimeout(timer); resolve(message); });
    });
  };
  const ready = rpc('initialize', { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'claude-code', version: '1' } })
      .then(() => proc.stdin.write(JSON.stringify({ jsonrpc: '2.0', method: 'notifications/initialized' }) + '\n'));
  return { proc, rpc, ready };
}
const mcp = startMcp();
const rpc = mcp.rpc;
await mcp.ready;

const navigated = await rpc('tools/call', { name: 'browser_navigate', arguments: { url: 'http://127.0.0.1:8123/' } });
const text = JSON.stringify(navigated.result ?? navigated.error);
check(!navigated.error && !navigated.result?.isError, `the agent opens a page through the extension (${text.slice(0, 120)})`);
const snapshot = await rpc('tools/call', { name: 'browser_snapshot', arguments: {} });
check(JSON.stringify(snapshot.result).includes('Card ending 4242'), 'the agent reads the page');

// The agent's tab is in a tab group with its session's name.
const groups = await manage.evaluate(() => chrome.tabGroups.query({}));
check(groups.some(g => g.title === SESSION), `its tab group is named "${SESSION}" (${groups.map(g => g.title).join(', ')})`);
// The agent's first page opens in the tab it was given: its group holds that one tab, and no blank tab is left over.
const group = groups.find(g => g.title === SESSION);
const groupTabs = await manage.evaluate(id => chrome.tabs.query({ groupId: id }), group.id);
check(groupTabs.length === 1, `the agent's first page leaves one tab in its group (${groupTabs.map(t => t.url).join(', ')})`);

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
await signIn.goto('http://localhost:8123/sign-in');
await signIn.close();
const own = await extensionPage(`panel.html?tab=${manageTab.id}`, PANEL);
await own.evaluate(() => {
  const frame = document.createElement('iframe');
  frame.src = 'http://localhost:8123/framed';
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
  // First run once an agent has connected with the token: the dashboard's address, once, the token a click away.
  const first = await extensionPage(`panel.html?tab=${agentTab.id}`, PANEL);
  await first.getByText('Chat with your agents beside their tabs').waitFor();
  check(await first.getByLabel('Browser tool token').count() === 0, 'the token stops leading once an agent has connected with it');
  await first.getByRole('button', { name: 'Browser tool token' }).click();
  check((await first.getByLabel('Browser tool token').textContent()) === token, 'the token is one click away');
  await shoot(first, 'panel-token', false);
  await first.getByRole('button', { name: 'Back' }).click();
  await shoot(first, 'panel-first-run', false);
  await first.getByLabel("Your Fleetlayer dashboard's address").fill('my dashboard');
  await first.getByRole('button', { name: 'Connect' }).click();
  await first.getByRole('alert').waitFor();
  await shoot(first, 'panel-first-run-error', false);
  // A dashboard kept from before the extension asked for its site: the panel asks for one more Connect.
  await first.evaluate(() => chrome.storage.local.set({ dashboardUrl: 'http://127.0.0.1:9' }));
  await first.reload();
  await first.getByText('This update needs your permission to reach your dashboard. Click Connect to allow it.').waitFor();
  check(await first.getByLabel("Your Fleetlayer dashboard's address").inputValue() === 'http://127.0.0.1:9', 'a dashboard without access asks for Connect again, with its address filled in');
  await shoot(first, 'panel-needs-access', false);
  await first.getByLabel("Your Fleetlayer dashboard's address").fill(DASHBOARD + '/sessions');
  await first.getByRole('button', { name: 'Connect' }).click();
  let stored;
  for (let i = 0; i < 50 && (stored = await first.evaluate(() => chrome.storage.local.get('dashboardUrl'))).dashboardUrl !== new URL(DASHBOARD).origin; i++)
    await sleep(100);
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
  // The session page is the panel's height: only the conversation scrolls, the message box sits at the bottom. The page
  // scrolls itself to the newest message once its fonts and pictures are in: give it that long, then measure.
  await frame.waitForFunction(() => {
    const chat = document.querySelector('.chat-scroll');
    return chat && document.fonts.status === 'loaded' && [...document.images].every(i => i.complete) &&
      chat.scrollTop + chat.clientHeight >= chat.scrollHeight - 2;
  }, null, { timeout: 5000 }).catch(() => {});
  const fit = await frame.evaluate(() => {
    const page = document.scrollingElement;
    const box = document.querySelector('.composer-box').getBoundingClientRect();
    const chat = document.querySelector('.chat-scroll');
    return { pageScrolls: page.scrollHeight > page.clientHeight + 1, gap: Math.round(innerHeight - box.bottom),
      chatScrolls: chat.scrollHeight > chat.clientHeight, atNewest: chat.scrollTop + chat.clientHeight >= chat.scrollHeight - 2 };
  });
  check(!fit.pageScrolls && fit.chatScrolls && fit.atNewest && fit.gap <= 16,
      `only the conversation scrolls, at its newest message, the message box at the bottom (${JSON.stringify(fit)})`);
  await shoot(first, 'panel-chat', false);
  await first.close();

  // While the chat loads, a skeleton of it from the first moment, never a blank pane (Nathan, 10 Dec 2026): the
  // agent's name, a spinner that turns with Reduce Motion on, the frame hidden until it has loaded.
  let release;
  const held = new Promise(resolve => release = resolve);
  const panelRoute = url => url.href.startsWith(`${DASHBOARD}/_/panel/session`);
  await context.route(panelRoute, async route => {
    await held;
    await route.continue();
  });
  const loading = await extensionPage(`panel.html?tab=${agentTab.id}`, PANEL);
  await loading.emulateMedia({ reducedMotion: 'reduce' });
  await loading.locator('.chat-skeleton').waitFor();
  check((await loading.locator('.chat-skeleton h1').textContent()) === `${SESSION} on edge`, "the panel shows the agent's name while its chat loads");
  check(await loading.locator('.chat-frame').evaluate(f => getComputedStyle(f).visibility) === 'hidden', 'the frame stays hidden until it has loaded');
  const spin = await loading.locator('.chat-skeleton .spinner').evaluate(s => getComputedStyle(s).animationName);
  check(spin === 'spin', `the spinner turns with Reduce Motion on (${spin})`);
  await shoot(loading, 'panel-chat-loading', false);
  const box = sel => loading.locator(sel).first().evaluate(e => {
    const r = e.getBoundingClientRect();
    return { x: r.x, y: r.y, w: r.width, h: r.height };
  });
  const before = { name: await box('.skeleton-top h1'), top: await box('.skeleton-top'), composer: await box('.skeleton-composer'), details: await box('.skeleton-details') };
  release();
  await loading.locator('.chat-loader[data-state="shown"]').waitFor();
  check(await loading.locator('.chat-skeleton').count() === 0, 'the chat takes its place once it has loaded');
  // The chat lands on its skeleton: its name, its rule, Details and its message box where the skeleton drew them.
  const chat = loading.frames().find(f => f.url().includes('/sessions/edge/'));
  await chat.locator('body.framed').waitFor();
  const inFrame = sel => chat.locator(sel).first().evaluate(e => {
    const r = e.getBoundingClientRect();
    return { x: r.x, y: r.y, w: r.width, h: r.height };
  });
  const after = { name: await inFrame('.session-title h1'), top: await inFrame('.session-top'), composer: await inFrame('.composer-box'), details: await inFrame('.session-details > summary') };
  for (const [part, keys] of [['name', ['x', 'y']], ['top', ['y', 'h']], ['composer', ['x', 'y', 'w', 'h']], ['details', ['y', 'h']]]) {
    const off = keys.map(k => Math.abs(before[part][k] - after[part][k]));
    check(Math.max(...off) <= 1.5, `the skeleton's ${part} is where the chat's is (${keys.map((k, i) => `${k} ${off[i].toFixed(1)}`).join(', ')})`);
  }
  await context.unroute(panelRoute);
  await loading.close();

  // A dashboard that can't be reached: said, with Retry, which opens the chat once it's back.
  const toDashboard = url => url.href.startsWith(DASHBOARD);
  await context.route(toDashboard, route => route.abort('connectionrefused'));
  const away = await extensionPage(`panel.html?tab=${agentTab.id}`, PANEL);
  await away.getByText("The chat didn't load").waitFor();
  check(true, "a dashboard that can't be reached is said, with Retry");
  await shoot(away, 'panel-chat-failed', false);
  check((await away.locator('.skeleton-top h1').textContent()) === `${SESSION} on edge`, 'it says which chat failed');
  check(await away.getByRole('button', { name: 'Change Fleetlayer URL' }).isVisible(), 'and offers to change the Fleetlayer URL');
  await context.unroute(toDashboard);
  await away.getByRole('button', { name: 'Retry' }).click();
  await away.locator('.chat-loader[data-state="shown"]').waitFor();
  check(true, 'Retry opens the chat once the dashboard answers');
  await away.close();

  // A slow dashboard: the chat arriving after the 10 s failure still takes its place.
  let late;
  const slow = new Promise(resolve => late = resolve);
  await context.route(panelRoute, async route => {
    await slow;
    await route.continue();
  });
  const slowPanel = await extensionPage(`panel.html?tab=${agentTab.id}`, PANEL);
  await slowPanel.getByText("The chat didn't load").waitFor({ timeout: 15_000 });
  late();
  await slowPanel.locator('.chat-loader[data-state="shown"]').waitFor();
  check(await slowPanel.getByText("The chat didn't load").count() === 0, 'a chat that loads after the failure has shown takes its place');
  await context.unroute(panelRoute);
  await slowPanel.close();

  // A tab that isn't an agent's.
  const other = await extensionPage(`panel.html?tab=${manageTab.id}`, PANEL);
  await other.getByText("Agents can't use this page").waitFor();
  await shoot(other, 'panel-not-an-agent', false);
  await other.close();

  // Inviting the agent to a tab of the person's own, while it's connected: the tab joins its tabs.
  const given = await invite('/shop/1', 'connected');
  // An invitation for a page the tab has left since isn't carried out.
  const moved = await manage.evaluate(id => chrome.runtime.sendMessage({ type: 'inviteTab', tabId: id, session: 'deploy@edge', url: 'http://127.0.0.1:8123/elsewhere' }), manageTab.id);
  check(!moved.success && /tab changed/.test(moved.error), `a tab that moved on isn't grouped (${JSON.stringify(moved)})`);
  // The agent closing a tab the person gave it lets go of it: the tab stays open, theirs again.
  const listed = JSON.stringify((await rpc('tools/call', { name: 'browser_tabs', arguments: { action: 'list' } })).result);
  const index = Number(/- (\d+):[^\n]*shop\/1/.exec(JSON.parse(listed).content[0].text)?.[1]);
  check(Number.isInteger(index), `the agent lists the tab it was given (${listed.slice(0, 300)})`);
  await rpc('tools/call', { name: 'browser_tabs', arguments: { action: 'close', index } });
  for (let i = 0; i < 50 && (await ask(given.id)).session; i++)
    await sleep(100);
  const kept = await manage.evaluate(id => chrome.tabs.get(id).catch(() => null), given.id);
  check(!!kept && kept.groupId === -1 && !(await ask(given.id)).session,
      `closing it leaves the person's tab open, out of the agent's group (${JSON.stringify(kept && { url: kept.url, groupId: kept.groupId })})`);
}

// Invite the agent from the panel beside a web page of the person's own; gives that tab.
async function invite(path, when) {
  // In a window of its own: a tab opened beside an agent's tab can land in its group.
  const url = `http://127.0.0.1:8123${path}`;
  await manage.evaluate(u => chrome.windows.create({ url: u, focused: false }), url);
  let tab;
  for (let i = 0; i < 100 && !(tab = (await manage.evaluate(u => chrome.tabs.query({ url: u }), url))[0])?.title?.startsWith('Checkout'); i++)
    await sleep(100);
  const panel = await extensionPage(`panel.html?tab=${tab.id}`, PANEL);
  let frame;
  for (let i = 0; i < 100 && !(frame = panel.frames().find(f => f.url().includes('/_/panel/invite'))); i++)
    await sleep(100);
  check(!!frame, `the panel beside a page of the person's own offers the invitation (${when}: ${JSON.stringify(await ask(tab.id))})`);
  await frame.getByText('Invite an agent to this tab').waitFor();
  check(await frame.locator('.invite-tab', { hasText: 'Checkout · 127.0.0.1:8123' }).isVisible(), "the invitation names the tab by its title");
  if (when === 'connected')
    await shoot(panel, 'panel-invite', false);
  // Opened from the keyboard (↓ on the field), as a person can. In CI a click here now and then found the field's own
  // label at the field's centre for the whole timeout, though nothing draws it there (sc-12408).
  const agent = frame.getByRole('combobox', { name: 'Agent' });
  await agent.focus();
  await agent.press('ArrowDown');
  // The list opens with the focus in its search: typing keeps the sessions that match.
  await frame.locator('.select-search:focus').waitFor();
  if (when === 'connected')
    await shoot(panel, 'panel-invite-open', false);
  await panel.keyboard.type('edge dep');
  const listed = await frame.locator('.select-option:not([hidden])').allTextContents();
  check(listed.length === 1 && listed[0] === 'deploy on edge', `searching the sessions keeps the ones that match (${listed.join(', ')})`);
  if (when === 'connected')
    await shoot(panel, 'panel-invite-search', false);
  await frame.getByRole('option', { name: 'deploy on edge' }).click();
  if (when === 'connected')
    await shoot(panel, 'panel-invite-picked', false);
  await frame.getByRole('button', { name: 'Invite' }).click();
  // The panel puts the tab in the agent's group, and opens its chat.
  for (let i = 0; i < 100 && !panel.frames().some(f => f.url().includes('/sessions/edge/f4e2')); i++)
    await sleep(100);
  check(panel.frames().some(f => f.url().includes('/sessions/edge/f4e2')), `after inviting, the panel shows ${ADDRESS}'s chat (${when})`);
  const context_ = await ask(tab.id);
  check(context_.session === ADDRESS && context_.connected === (when === 'connected'),
      `the tab is ${ADDRESS}'s, ${when} (${JSON.stringify(context_)})`);
  await panel.close();
  return tab;
}

// Once the agent has gone, its tabs are still its own: the person can still tell it something.
mcp.proc.kill();
for (let i = 0; i < 50 && (await ask(agentTab.id)).connected; i++)
  await sleep(100);
const after = await ask(agentTab.id);
check(after.session === ADDRESS && !after.connected, `its grey group is still ${ADDRESS}'s (${JSON.stringify(after)})`);

if (DASHBOARD) {
  // Invited while it isn't connected: the tab waits in its grey group, which its next connection takes.
  const waitingTab = await invite('/shop/2', 'not connected');
  const [waitingGroup] = await manage.evaluate(id => chrome.tabs.get(id).then(t => chrome.tabGroups.get(t.groupId)), waitingTab.id)
      .then(g => [g]);
  check(waitingGroup.title === SESSION && waitingGroup.color === 'grey', `it waits in a grey group named ${SESSION} (${JSON.stringify(waitingGroup)})`);
  const again = startMcp();
  await again.ready;
  const tabs = await again.rpc('tools/call', { name: 'browser_tabs', arguments: { action: 'list' } });
  const listed = JSON.stringify(tabs.result ?? tabs.error);
  check(listed.includes('/shop/2'), `its next connection has the tab it was invited to (${listed.slice(0, 300)})`);
  check((await ask(waitingTab.id)).connected, 'the invited tab is the agent\'s again, connected');
  again.proc.kill();
}

// An agent whose first step opens a new tab (`browser_tabs new`) leaves no blank tab: the one it was given closes.
const blankTabs = () => manage.evaluate(() => chrome.tabs.query({ url: 'about:blank' }).then(tabs => tabs.length));
const blanksBefore = await blankTabs();
const opener_ = startMcp('opener', 'opener@edge');
await opener_.ready;
const opened = await opener_.rpc('tools/call', { name: 'browser_tabs', arguments: { action: 'new', url: 'http://127.0.0.1:8123/shop/new' } });
const openedText = JSON.stringify(opened.result ?? opened.error);
check(!opened.error && !opened.result?.isError && !openedText.includes('about:blank'),
    `an agent's first new tab leaves no blank tab in its list (${openedText.slice(0, 200)})`);
const [newTab] = await manage.evaluate(() => chrome.tabs.query({ url: 'http://127.0.0.1:8123/shop/new' }));
check(newTab?.groupId >= 0, 'its new tab is in its group');
check((await blankTabs()) === blanksBefore, `nor in Chrome (${blanksBefore} blank before, ${await blankTabs()} after)`);
opener_.proc.kill();

// A tab Chrome takes away for a moment stays the client's (sc-11973). The node's browser bridge, played here by a
// version 2 client. Chrome takes the tab while it shows another extension's page (in a person's Chrome, a password
// manager's frame does the same; this Chromium doesn't for a frame): attaching again fails with Chrome's error while
// it's there, and the client has the same tab, and its page, once it has gone.
{
  const { WebSocketServer } = require('ws');
  const relay = new WebSocketServer({ host: '127.0.0.1', port: 8124 });
  const socket = new Promise(resolve => relay.on('connection', resolve));
  const connectPage = await context.newPage();
  await connectPage.goto(`chrome-extension://${ID}/connect.html?mcpRelayUrl=${encodeURIComponent('ws://127.0.0.1:8124/x')}` +
    `&client=${encodeURIComponent(JSON.stringify({ name: 'bridge' }))}&protocolVersion=2&token=${token}` +
    `&tabGroupTitle=reattach&fleetlayerSession=${encodeURIComponent('reattach@edge')}`);
  const ws = await socket;
  const events = [];
  const answers = new Map();
  ws.on('message', data => {
    const message = JSON.parse(String(data));
    if (message.id !== undefined)
      answers.get(message.id)?.(message);
    else
      events.push(message);
  });
  let lastId = 0;
  const call = (method, params) => new Promise(resolve => {
    const id = ++lastId;
    answers.set(id, resolve);
    ws.send(JSON.stringify({ id, method, params }));
  });
  const until = async (what, test) => {
    for (let i = 0; i < 100; i++) {
      const found = test();
      if (found)
        return found;
      await sleep(100);
    }
    throw new Error(`FAILED: waiting for ${what}`);
  };
  const created = await until('the client\'s tab', () => events.find(e => e.method === 'chrome.tabs.onCreated'));
  const tabId = created.params[0].id;
  check(!(await call('chrome.debugger.attach', [{ tabId }, '1.3'])).error, 'the client attaches its tab');
  await call('chrome.debugger.sendCommand', [{ tabId }, 'Page.navigate', { url: 'http://127.0.0.1:8123/shop/fill' }]);
  const shop = await until('the page', () => context.pages().find(p => p.url().endsWith('/shop/fill')));
  await shop.waitForLoadState();
  // Chromium's own extensions have workers too: the other extension's is its sw.js.
  const worker = await until('the other extension', () => context.serviceWorkers().find(w => w.url().endsWith('/sw.js')));
  const other = new URL(worker.url()).host;
  await shop.goto(`chrome-extension://${other}/frame.html`);
  const detached = await until('the detach', () => events.find(e => e.method === 'chrome.debugger.onDetach'));
  check(detached.params[1] !== 'released', `Chrome takes the tab away while it shows another extension's page (${detached.params[1]})`);
  const taken = await call('chrome.debugger.attach', [{ tabId }, '1.3']);
  check(!!taken.error && !/not owned/.test(taken.error), `attaching again fails with Chrome's error while it's there (${taken.error})`);
  await shop.goto('http://127.0.0.1:8123/shop/fill', { waitUntil: 'commit' });
  let back;
  for (let i = 0; i < 30 && (!back || back.error); i++) {
    back = await call('chrome.debugger.attach', [{ tabId }, '1.3']);
    if (back.error)
      await sleep(200);
  }
  check(!back.error, `once it has gone, the client attaches the same tab (${back.error ?? 'ok'})`);
  const read = await call('chrome.debugger.sendCommand', [{ tabId }, 'Runtime.evaluate', { expression: 'location.pathname', returnByValue: true }]);
  check(read.result?.result?.value === '/shop/fill', `and reads its page (${JSON.stringify(read.result ?? read.error)})`);
  // The bridge lets go of a tab for a moment when it doesn't answer after an attach, then attaches it again: the
  // debugger detaches, the tab stays the client's, and, as with chrome.debugger's own detach, no onDetach follows.
  const detachesBefore = events.filter(e => e.method === 'chrome.debugger.onDetach').length;
  const letGo = await call('chrome.debugger.detach', [{ tabId }]);
  check(!letGo.error, `the client lets go of its tab for a moment (${letGo.error ?? 'ok'})`);
  // getTargets counts Playwright's own connection as attached; the extension's attach fails only while its own is there.
  const free = await manage.evaluate(async id => {
    try {
      await chrome.debugger.attach({ tabId: id }, '1.3');
      await chrome.debugger.detach({ tabId: id });
      return 'free';
    } catch (error) {
      return String(error);
    }
  }, tabId);
  check(free === 'free', `and its debugger is detached (${free})`);
  const regained = await call('chrome.debugger.attach', [{ tabId }, '1.3']);
  check(!regained.error, `then attaches it again (${regained.error ?? 'ok'})`);
  const reread = await call('chrome.debugger.sendCommand', [{ tabId }, 'Runtime.evaluate', { expression: 'location.pathname', returnByValue: true }]);
  check(reread.result?.result?.value === '/shop/fill', `and reads its page again (${JSON.stringify(reread.result ?? reread.error)})`);
  check(events.filter(e => e.method === 'chrome.debugger.onDetach').length === detachesBefore, 'with no onDetach for its own detach');
  check(!events.some(e => e.method === 'chrome.tabs.onCreated' && e.params[0]?.id === tabId && e !== created), 'nor a new tab');
  // The bridge lets go of a tab it left open for the person (sc-12203): the extension lets go of it too, so it stays
  // open, out of the agent's group and no agent's, and the client can't attach it again.
  const released = await call('Fleetlayer.releaseTab', [{ tabId }]);
  check(!released.error, `the client lets go of its tab (${released.error ?? 'ok'})`);
  await until('the release', () => events.find(e => e.method === 'chrome.debugger.onDetach' && e.params[0]?.tabId === tabId && e.params[1] === 'released'));
  const kept = await manage.evaluate(id => chrome.tabs.get(id), tabId);
  const keptContext = await ask(tabId);
  check(kept.groupId < 0 && !keptContext.session, `the tab stays open, in no group and no agent's (${kept.groupId} ${JSON.stringify(keptContext)})`);
  const again = await call('chrome.debugger.attach', [{ tabId }, '1.3']);
  check(!!again.error, `the client can't attach it again (${again.error ?? 'attached'})`);
  const notMine = await call('Fleetlayer.releaseTab', [{ tabId: manageTab.id }]);
  check(!!notMine.error, `nor let go of a tab that isn't its own (${notMine.error ?? 'let go'})`);
  ws.close();
  relay.close();
}

// An agent never drives the extension's own pages (sc-12017): there a script would have the extension's rights, every
// tab's debugger and every site's cookies. Each way in is refused, and a tab that gets there by another route (the
// person, a link) is let go of before the agent can use it.
{
  const intruder = startMcp('intruder', 'intruder@edge');
  await intruder.ready;
  const call = (name, args) => intruder.rpc('tools/call', { name, arguments: args });
  const failed = r => !!r.error || !!r.result?.isError;
  const hasExtensionRights = async () => JSON.stringify((await call('browser_evaluate', { function: '() => typeof chrome?.debugger' })).result ?? '').includes('object');
  // The frame is added after the tab is already the agent's, so the frame tree check and the events (an
  // out-of-process frame's address shows only in its Target events) are both what's tested.
  // From the blank tab a client is given, whose page Chrome reports with the extension as its precursor origin: a frame
  // on the side panel's page, and a navigation there, by script. Every frame the agent can reach must lack the
  // extension's rights, whether Chrome blocks the load or the extension lets go of the tab.
  const framesWithRights = async () => {
    const r = await call('browser_evaluate', { function: `async () => {
      const seen = [typeof chrome?.debugger];
      for (const f of document.querySelectorAll('iframe')) {
        try { seen.push(typeof f.contentWindow.chrome?.debugger); } catch { seen.push('cross-origin'); }
      }
      return seen;
    }` });
    return JSON.stringify(r.result ?? r.error);
  };
  const framed = await call('browser_evaluate', { function: `async () => {
    const f = document.createElement('iframe');
    f.src = 'chrome-extension://${ID}/panel.html';
    document.body.append(f);
    await new Promise(r => setTimeout(r, 1500));
    let inside;
    try { inside = typeof f.contentWindow.chrome?.debugger + ' ' + f.contentWindow.location.href; } catch (e) { inside = 'blocked: ' + e.message; }
    return [location.href, inside];
  }` });
  const framedText = JSON.stringify(framed.result ?? framed.error);
  const framesText = await framesWithRights();
  check(!framedText.includes('object') && !framesText.includes('object'), `a frame on the side panel's page, added by script in the agent's blank tab, never has the extension's rights (${framedText.slice(0, 160)} ${framesText.slice(0, 80)})`);
  const moved = await call('browser_evaluate', { function: `() => { location.href = 'chrome-extension://${ID}/panel.html'; return location.href; }` });
  await sleep(1500);
  const after = await call('browser_evaluate', { function: '() => [location.href, typeof chrome?.debugger]' });
  const afterText = JSON.stringify(after.result ?? after.error);
  check(!afterText.includes('object') && !(await framesWithRights()).includes('object'), `nor does a navigation there by script (${JSON.stringify(moved.result ?? moved.error).slice(0, 80)} ${afterText.slice(0, 120)})`);
  // What makes both hold: the agent's blank tab is a tab the extension opened, not its connect page sent to
  // about:blank, so Chrome treats it as any page and blocks the extension's pages, which aren't web accessible. Were it
  // the connect page, script there could frame or open them with the extension's rights (it could before sc-12017).
  const blocked = await manage.evaluate(() => chrome.tabs.query({}).then(ts => ts.filter(t => t.groupId >= 0 && t.url.startsWith(location.origin)).length));
  check(blocked === 0, `no agent's tab is on one of the extension's pages after either (${blocked})`);
  const js = await call('browser_navigate', { url: `javascript:location.href='chrome-ext'+'ension://${ID}/panel.html'` });
  check(failed(js) && !(await hasExtensionRights()), `a javascript: address is refused before it runs (${JSON.stringify(js.result ?? js.error).slice(0, 140)})`);
  // Chrome shows the blocked navigation as chrome-extension://invalid/, another extension's page as far as its debugger
  // goes, so that tab went from the agent: it carries on in a new one.
  const mineTab = await call('browser_tabs', { action: 'new', url: 'http://127.0.0.1:8123/shop/mine' });
  check(!failed(mineTab), `the agent has a tab of its own (${JSON.stringify(mineTab.result ?? mineTab.error).slice(0, 160)})`);
  for (const page of ['panel.html', 'manage.html', 'connect.html', 'lib/background.mjs', 'PANEL.html?x=1#y']) {
    const url = `chrome-extension://${ID}/${page}`;
    const navigated = await call('browser_navigate', { url });
    check(failed(navigated) && !(await hasExtensionRights()), `an agent can't open the extension's ${page} (${JSON.stringify(navigated.result ?? navigated.error).slice(0, 140)})`);
    const opened = await call('browser_tabs', { action: 'new', url });
    check(failed(opened) && !(await hasExtensionRights()), `nor in a new tab (${JSON.stringify(opened.result ?? opened.error).slice(0, 140)})`);
  }
  const extensionTabs = await manage.evaluate(() => chrome.tabs.query({}).then(tabs => tabs.filter(t => t.groupId >= 0 && t.url.startsWith(location.origin)).length));
  check(extensionTabs === 0, `no agent's group holds one of the extension's pages (${extensionTabs})`);

  // The person takes the agent's tab to the side panel's page: the extension lets go of it, and the agent can't use it.
  const [mine] = await manage.evaluate(() => chrome.tabs.query({ url: 'http://127.0.0.1:8123/shop/mine' }));
  await manage.evaluate(id => chrome.tabs.update(id, { url: chrome.runtime.getURL('panel.html') }), mine.id);
  await sleep(1500);
  check(!(await hasExtensionRights()), "the agent can't use a tab the person took to the extension's page");
  const left = await ask(mine.id);
  check(!left.session && !left.connected, `and the extension let go of it (${JSON.stringify(left)})`);
  intruder.proc.kill();
}

// An agent leaves a page whose script keeps its main thread busy (sc-12551). Chrome answers nothing that page itself
// must answer, but it navigates the tab to another site all the same: the extension mustn't wait on the page before
// passing the navigation on. (To a page on the same site, Chrome can't: the new page shares the busy page's process.)
{
  const busy = startMcp('busy', 'busy@edge');
  await busy.ready;
  await busy.rpc('tools/call', { name: 'browser_navigate', arguments: { url: 'http://127.0.0.1:8123/busy' } });
  await sleep(3000);
  const started = Date.now();
  const away = await busy.rpc('tools/call', { name: 'browser_navigate', arguments: { url: 'http://localhost:8123/shop/after-busy' } });
  const took = Date.now() - started;
  check(!away.error && !away.result?.isError && took < 20_000,
      `an agent leaves a page that keeps its main thread busy (${took} ms: ${JSON.stringify(away.result ?? away.error).slice(0, 160)})`);
  busy.proc.kill();
}

await browser.close().catch(() => {});
try { process.kill(-browserProcess.pid); } catch {}
site.close();
console.log('all checks passed');
process.exit(0);
