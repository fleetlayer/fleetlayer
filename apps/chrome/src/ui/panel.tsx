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
// agent, the dashboard tells it (as the person) that it has the tab, and the panel puts the tab in its group.

import React, { useCallback, useEffect, useRef, useState } from 'react';
import { createRoot } from 'react-dom/client';

import type { TabContext } from '../sessions';
import type { PageMessage } from '../types';

const DASHBOARD_KEY = 'dashboardUrl';

// The dashboard's origin from what the person typed: a web address, with or without https://.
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

const Links: React.FC<{ onChangeDashboard?: () => void }> = ({ onChangeDashboard }) => (
  <div className='panel-links'>
    <a href='manage.html' target='_blank' rel='noreferrer'>Agents using this browser</a>
    {onChangeDashboard && <button type='button' onClick={onChangeDashboard}>Change dashboard</button>}
  </div>
);

const SetDashboard: React.FC<{ current?: string, onSet: (origin: string) => void }> = ({ current, onSet }) => {
  const [typed, setTyped] = useState(current ?? '');
  const [error, setError] = useState<string>();
  const submit = (e: React.FormEvent) => {
    e.preventDefault();
    const origin = dashboardOrigin(typed);
    if (!origin) {
      setError("That isn't a web address. Copy it from your dashboard's tab.");
      return;
    }
    onSet(origin);
  };
  return (
    <main className='panel-state'>
      <h1>Chat with your agents beside their tabs</h1>
      <form onSubmit={submit} noValidate>
        <label className='label' htmlFor='dashboard'>Your Fleetlayer dashboard's address</label>
        <input id='dashboard' className='input' type='url' inputMode='url' autoComplete='url' spellCheck={false}
          placeholder='https://dashboard.example.com' value={typed} autoFocus
          aria-invalid={error ? 'true' : undefined} aria-describedby={error ? 'dashboard-error' : undefined}
          onChange={e => { setTyped(e.target.value); setError(undefined); }} />
        {error
          ? <p className='field-error' id='dashboard-error' role='alert'>{error}</p>
          : <p className='field-hint'>The address you open your dashboard at.</p>}
        <button className='btn btn-primary btn-block' type='submit'>Connect</button>
      </form>
    </main>
  );
};

const PanelApp: React.FC = () => {
  const [dashboard, setDashboard] = useState<string | null>();
  const [changing, setChanging] = useState(false);
  const [context, setContext] = useState<ActiveTab>();

  const refresh = useCallback(() => void activeTabContext().then(setContext, () => setContext({ connected: false })), []);

  useEffect(() => {
    void chrome.storage.local.get(DASHBOARD_KEY).then(stored => setDashboard((stored[DASHBOARD_KEY] as string) ?? null));
    refresh();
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
    };
  }, [refresh]);

  const save = (origin: string) => {
    void chrome.storage.local.set({ [DASHBOARD_KEY]: origin });
    setDashboard(origin);
    setChanging(false);
  };

  // Nothing drawn until the address is read: the panel opens straight onto the chat.
  if (dashboard === undefined || context === undefined)
    return null;
  if (!dashboard || changing)
    return <SetDashboard current={dashboard ?? undefined} onSet={save} />;
  if (context.session) {
    const src = `${dashboard}/_/panel/session?to=${encodeURIComponent(context.session)}`;
    return <iframe className='chat-frame' key={src} src={src} title='Chat with the agent'
      allow='clipboard-write' />;
  }
  if (isWebPage(context.url)) {
    return (
      <main className='panel-invite'>
        <Invite dashboard={dashboard} tab={context} onInvited={refresh} />
        <Links onChangeDashboard={() => setChanging(true)} />
      </main>
    );
  }
  return (
    <main className='panel-state'>
      <h1>Agents can't use this page</h1>
      <p>Open a web page to invite an agent to it.</p>
      <Links onChangeDashboard={() => setChanging(true)} />
    </main>
  );
};

const container = document.getElementById('root');
if (container)
  createRoot(container).render(<PanelApp />);
