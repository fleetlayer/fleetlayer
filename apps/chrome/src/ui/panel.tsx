/**
 * Copyright 2026 Nathan Broadbent
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 * http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

// Fleetlayer's side panel (docs/chrome.md): beside an agent's tab, the agent's chat, which is the person's own
// dashboard's page for that session, framed. The dashboard signs the person in and checks every message, as on its
// own pages; the panel keeps only the dashboard's address. On a tab no agent has, the dashboard's invitation: pick an
// agent, the dashboard tells it (as the person) that it has the tab, and the panel puts the tab in its group. A fresh
// install's panel leads with setup: the browser tool's token, then the dashboard's address; the token stays one click
// away (Browser tool token) once an agent has connected with it.

import React, { useCallback, useEffect, useRef, useState } from 'react';
import { createRoot } from 'react-dom/client';

import { ROTATE_NOTE, TOKEN_USED_KEY, TokenField, TokenHint, tokenUsed, useAuthToken } from './authToken';

import type { TabContext } from '../sessions';
import type { PageMessage } from '../types';

const DASHBOARD_KEY = 'dashboardUrl';

// The dashboard's origin from what the person typed: a web address, with or without https://.
// The sites Fleetlayer for Chrome may reach: the dashboard's only, asked for when the person connects it (sc-12415).
// Chrome sends the dashboard's SameSite=Strict sign-in cookie to the panel's frame only with that access. Agents' tabs
// need none: the debugger reaches them.
export const dashboardHosts = (origin: string) => [`${new URL(origin).protocol}//${new URL(origin).hostname}/*`];

export function dashboardOrigin(typed: string): string | undefined {
  const text = typed.trim();
  if (!text)
    return undefined;
  try {
    const url = new URL(/^[a-z]+:\/\//i.test(text) ? text : `https://${text}`);
    if (url.protocol !== 'https:' && url.protocol !== 'http:')
      return undefined;
    // Chrome's parser lets a space into a host name ("my dashboard"); a real one is letters, digits, dots and dashes
    // (an international name arrives as punycode), or an IPv6 address.
    if (!/^[a-z0-9.-]+$|^\[[0-9a-f:.]+\]$/i.test(url.hostname))
      return undefined;
    return url.origin;
  } catch {
    return undefined;
  }
}

// `panel.html?tab=<id>` is the panel for that one tab, opened as a page of its own (the end-to-end test does).
const pinnedTab = Number(new URLSearchParams(location.search).get('tab')) || undefined;

type ActiveTab = TabContext & { tabId?: number };

async function activeTabContext(): Promise<ActiveTab> {
  const [tab] = pinnedTab ? [{ id: pinnedTab }] : await chrome.tabs.query({ active: true, lastFocusedWindow: true });
  if (!tab?.id)
    return { connected: false };
  const context: TabContext = await chrome.runtime.sendMessage<PageMessage>({ type: 'tabContext', tabId: tab.id });
  return { ...context, tabId: tab.id };
}

// A page an agent can use: Chrome's own pages and other extensions' can't be given to one.
const isWebPage = (url?: string) => !!url && /^https?:\/\//.test(url);

// The dashboard's invitation for this tab. Its page says which agent it invited, by a message only the dashboard's
// own page in this frame can send.
const Invite: React.FC<{ dashboard: string, tab: ActiveTab, onInvited: () => void }> = ({ dashboard, tab, onInvited }) => {
  const frame = useRef<HTMLIFrameElement>(null);
  const [error, setError] = useState<string>();
  useEffect(() => {
    const onMessage = (e: MessageEvent) => {
      if (e.origin !== dashboard || e.source !== frame.current?.contentWindow)
        return;
      const data = e.data as { type?: unknown, session?: unknown, tabId?: unknown, url?: unknown };
      if (data?.type !== 'fleetlayer.invited' || typeof data.session !== 'string' || typeof data.url !== 'string')
        return;
      // Only the tab this invitation was for, still on the page the agent was told about.
      if (tab.tabId === undefined || data.tabId !== tab.tabId) {
        setError('The tab changed: invite it again.');
        return;
      }
      void chrome.runtime.sendMessage<PageMessage>({ type: 'inviteTab', tabId: tab.tabId, session: data.session, url: data.url })
          .then((r: { success: boolean, error?: string }) => r.success ? onInvited() : setError(r.error));
    };
    window.addEventListener('message', onMessage);
    return () => window.removeEventListener('message', onMessage);
  }, [dashboard, tab.tabId, onInvited]);
  const src = `${dashboard}/_/panel/invite?url=${encodeURIComponent(tab.url ?? '')}&title=${encodeURIComponent(tab.title ?? '')}&tab=${tab.tabId}`;
  return (
    <>
      {error && <p className='notice is-bad' role='alert'>{error}</p>}
      <iframe ref={frame} className='invite-frame' key={src} src={src} title='Invite an agent to this tab' />
    </>
  );
};

// How long the chat may take before the panel says it didn't load. It reads the agent's conversation from the agent's
// own computer, which takes a second or two; ten is something wrong.
const LOAD_TIMEOUT_MS = 10_000;

// The agent's chat, framed. Until the dashboard's page has loaded, a skeleton of it in its place: the agent's name, a
// spinner, its messages and its message box, so the panel is never a blank pane. A dashboard that can't be reached, or
// a page that hasn't loaded in ten seconds, says so, with Retry.
const ChatFrame: React.FC<{ src: string, dashboard: string, session: string, onChangeDashboard: () => void }> = ({ src, dashboard, session, onChangeDashboard }) => {
  const [attempt, setAttempt] = useState(0);
  const [state, setState] = useState<'loading' | 'shown' | 'failed'>('loading');
  const unreachable = useRef(false);
  useEffect(() => {
    setState('loading');
    unreachable.current = false;
    const fail = () => setState(now => now === 'loading' ? 'failed' : now);
    const timer = setTimeout(fail, LOAD_TIMEOUT_MS);
    // A frame's load can't tell a page from Chrome's error page; a request to the dashboard can tell it's away.
    fetch(dashboard, { method: 'HEAD', mode: 'no-cors', cache: 'no-store', credentials: 'omit' }).catch(() => {
      unreachable.current = true;
      fail();
    });
    return () => clearTimeout(timer);
  }, [dashboard, attempt]);
  const at = session.lastIndexOf('@');
  const name = at > 0 ? session.slice(0, at) : session;
  const node = at > 0 ? session.slice(at + 1) : '';
  // The session page's top, as it will load (dashboard.css .session-top): so its name and rule don't move.
  const top = (status: React.ReactNode, details = true) => (
    <header className='skeleton-top'>
      <div className='skeleton-title'>
        <h1>{name}{node && <span className='on'> on {node}</span>}</h1>
        <p className='skeleton-status'>{status}</p>
      </div>
      {details && <span className='skeleton-details' aria-hidden='true' />}
    </header>
  );
  return (
    <div className='chat-loader' data-state={state}>
      {/* A chat that loads after the failure has shown (a slow dashboard) still takes its place. */}
      <iframe className='chat-frame' key={attempt} src={src} title='Chat with the agent' allow='clipboard-write'
        onLoad={() => setState(unreachable.current ? 'failed' : 'shown')} />
      {state === 'loading' && (
        <div className='chat-skeleton' role='status' aria-label={`Opening ${name}'s chat`}>
          {top(<><span className='spinner' aria-hidden='true' /><i className='bone is-line' aria-hidden='true' /></>)}
          <div className='skeleton-rows' aria-hidden='true'>
            <i className='bone is-them' /><i className='bone is-you' /><i className='bone is-them is-long' /><i className='bone is-them' />
          </div>
          <div className='skeleton-composer' aria-hidden='true'>
            <svg className='i' viewBox='0 0 24 24'><path d='M15 7l-6.5 6.5a1.5 1.5 0 0 0 3 3l6.5 -6.5a3 3 0 0 0 -6 -6l-6.5 6.5a4.5 4.5 0 0 0 9 9l6.5 -6.5' /></svg>
            <span className='placeholder'>Message {name}</span>
            <span className='send'>Send</span>
          </div>
        </div>
      )}
      {state === 'failed' && (
        <div className='chat-skeleton chat-failed'>
          {top(null, false)}
          <main className='panel-state'>
            <h2>The chat didn't load</h2>
            <p>{new URL(dashboard).host} didn't answer.</p>
            <div><button type='button' className='btn btn-primary' onClick={() => setAttempt(n => n + 1)}>Retry</button></div>
            <div className='panel-links'><button type='button' onClick={onChangeDashboard}>Change dashboard</button></div>
          </main>
        </div>
      )}
    </div>
  );
};

const Links: React.FC<{ onToken: () => void, onChangeDashboard?: () => void }> = ({ onToken, onChangeDashboard }) => (
  <div className='panel-links'>
    <button type='button' onClick={onToken}>Browser tool token</button>
    <a href='manage.html' target='_blank' rel='noreferrer'>Agents using this browser</a>
    {onChangeDashboard && <button type='button' onClick={onChangeDashboard}>Change dashboard</button>}
  </div>
);

// The token on its own: one click from every view of the panel.
const TokenView: React.FC<{ onBack: () => void }> = ({ onBack }) => {
  const [token, rotate] = useAuthToken();
  return (
    <main className='panel-state'>
      <div className='panel-links'>
        <button type='button' onClick={onBack}>‹ Back</button>
      </div>
      <h1>Browser tool token</h1>
      <TokenHint />
      <TokenField token={token} />
      <div className='rotate'>
        <p>{ROTATE_NOTE}</p>
        <button type='button' className='btn' onClick={rotate}>Rotate token</button>
      </div>
    </main>
  );
};

// The first run, and changing the dashboard later. Until an agent has connected with the token, the token leads.
const SetDashboard: React.FC<{ current?: string, withToken: boolean, needsAccess?: boolean, onSet: (origin: string) => void, onToken?: () => void }> = ({ current, withToken, needsAccess, onSet, onToken }) => {
  const [typed, setTyped] = useState(current ?? '');
  const [error, setError] = useState<string>();
  const submit = (e: React.FormEvent) => {
    e.preventDefault();
    const origin = dashboardOrigin(typed);
    if (!origin) {
      setError("That isn't a web address. Copy it from your dashboard's tab.");
      return;
    }
    // Asked straight away, inside the click: Chrome only shows its prompt for a person's gesture.
    chrome.permissions.request({ origins: dashboardHosts(origin) }).then(granted => {
      if (granted)
        onSet(origin);
      else
        setError('Fleetlayer for Chrome needs to reach your dashboard to show your chats. Click Connect and allow it.');
    }, () => setError('Fleetlayer for Chrome needs to reach your dashboard to show your chats. Click Connect and allow it.'));
  };
  const [token] = useAuthToken();
  const form = (
      <form onSubmit={submit} noValidate>
        <label className='label' htmlFor='dashboard'>Your Fleetlayer dashboard's address</label>
        <input id='dashboard' className='input' type='url' inputMode='url' autoComplete='url' spellCheck={false}
          placeholder='https://dashboard.example.com' value={typed} autoFocus={!withToken}
          aria-invalid={error ? 'true' : undefined} aria-describedby={error ? 'dashboard-error' : undefined}
          onChange={e => { setTyped(e.target.value); setError(undefined); }} />
        {error && <p className='field-error' id='dashboard-error' role='alert'>{error}</p>}
        {needsAccess && !error && <p className='notice is-info'>Click Connect to let Fleetlayer for Chrome reach your dashboard.</p>}
        <button className={`btn btn-block${withToken ? '' : ' btn-primary'}`} type='submit'>Connect</button>
      </form>
  );
  if (!withToken) {
    return (
      <main className='panel-state'>
        <h1>Chat with your agents beside their tabs</h1>
        {form}
        {onToken && <Links onToken={onToken} />}
      </main>
    );
  }
  return (
    <main className='panel-state'>
      <h1>Set up Fleetlayer for Chrome</h1>
      <ol className='setup-steps'>
        <li>
          <h2>Give your browser tool this token</h2>
          <TokenHint />
          <TokenField token={token} />
        </li>
        <li>
          <h2>Connect your dashboard</h2>
          {form}
        </li>
      </ol>
    </main>
  );
};

const PanelApp: React.FC = () => {
  const [dashboard, setDashboard] = useState<string | null>();
  const [changing, setChanging] = useState(false);
  const [context, setContext] = useState<ActiveTab>();
  const [showToken, setShowToken] = useState(false);
  const [used, setUsed] = useState(tokenUsed);
  const [access, setAccess] = useState<boolean>();

  const refresh = useCallback(() => void activeTabContext().then(setContext, () => setContext({ connected: false })), []);

  useEffect(() => {
    void chrome.storage.local.get(DASHBOARD_KEY).then(async stored => {
      const origin = (stored[DASHBOARD_KEY] as string) ?? null;
      // A dashboard connected before the extension asked for its site (before sc-12415) needs one more Connect.
      setAccess(origin ? await chrome.permissions.contains({ origins: dashboardHosts(origin) }) : true);
      setDashboard(origin);
    });
    refresh();
    // An agent connecting with the token (on the connect page) moves the panel past the setup step.
    const onStorage = (e: StorageEvent) => {
      if (e.key === TOKEN_USED_KEY || e.key === null)
        setUsed(tokenUsed());
    };
    window.addEventListener('storage', onStorage);
    // The panel follows the tab in front: switching tabs, a tab joining or leaving a group, another window.
    const onUpdated = (_tabId: number, change: chrome.tabs.OnUpdatedInfo) => {
      if (change.groupId !== undefined || change.status === 'complete')
        refresh();
    };
    chrome.tabs.onActivated.addListener(refresh);
    chrome.tabs.onUpdated.addListener(onUpdated);
    chrome.windows.onFocusChanged.addListener(refresh);
    return () => {
      chrome.tabs.onActivated.removeListener(refresh);
      chrome.tabs.onUpdated.removeListener(onUpdated);
      chrome.windows.onFocusChanged.removeListener(refresh);
      window.removeEventListener('storage', onStorage);
    };
  }, [refresh]);

  const save = (origin: string) => {
    // The old dashboard's site goes with it, unless it's the same site.
    if (dashboard && dashboardHosts(dashboard)[0] !== dashboardHosts(origin)[0])
      void chrome.permissions.remove({ origins: dashboardHosts(dashboard) });
    void chrome.storage.local.set({ [DASHBOARD_KEY]: origin });
    setDashboard(origin);
    setAccess(true);
    setChanging(false);
  };

  // Nothing drawn until the address is read: the panel opens straight onto the chat.
  if (dashboard === undefined || context === undefined || access === undefined)
    return null;
  const onToken = () => setShowToken(true);
  if (showToken)
    return <TokenView onBack={() => setShowToken(false)} />;
  if (!dashboard || changing || !access)
    return <SetDashboard current={dashboard ?? undefined} withToken={!used && !changing && !dashboard} needsAccess={!!dashboard && !access && !changing} onSet={save} onToken={onToken} />;
  if (context.session) {
    const src = `${dashboard}/_/panel/session?to=${encodeURIComponent(context.session)}`;
    return <ChatFrame key={src} src={src} dashboard={dashboard} session={context.session} onChangeDashboard={() => setChanging(true)} />;
  }
  if (isWebPage(context.url)) {
    return (
      <main className='panel-invite'>
        <Invite dashboard={dashboard} tab={context} onInvited={refresh} />
        <Links onToken={onToken} onChangeDashboard={() => setChanging(true)} />
      </main>
    );
  }
  return (
    <main className='panel-state'>
      <h1>Agents can't use this page</h1>
      <p>Open a web page to invite an agent to it.</p>
      <Links onToken={onToken} onChangeDashboard={() => setChanging(true)} />
    </main>
  );
};

const container = document.getElementById('root');
if (container)
  createRoot(container).render(<PanelApp />);
