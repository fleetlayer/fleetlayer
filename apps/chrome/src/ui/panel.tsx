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
// own pages; the panel keeps only the dashboard's address.

import React, { useCallback, useEffect, useState } from 'react';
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

async function activeTabContext(): Promise<TabContext> {
  const [tab] = pinnedTab ? [{ id: pinnedTab }] : await chrome.tabs.query({ active: true, lastFocusedWindow: true });
  if (!tab?.id)
    return { connected: false };
  return await chrome.runtime.sendMessage<PageMessage>({ type: 'tabContext', tabId: tab.id });
}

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
        {error && <p className='field-error' id='dashboard-error' role='alert'>{error}</p>}
        <button className='btn btn-primary btn-block' type='submit'>Connect</button>
      </form>
    </main>
  );
};

const PanelApp: React.FC = () => {
  const [dashboard, setDashboard] = useState<string | null>();
  const [changing, setChanging] = useState(false);
  const [context, setContext] = useState<TabContext>();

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
  return (
    <main className='panel-state'>
      <h1>This tab isn't an agent's</h1>
      <p>When one of your agents opens a tab, its chat shows here.</p>
      <Links onChangeDashboard={() => setChanging(true)} />
    </main>
  );
};

const container = document.getElementById('root');
if (container)
  createRoot(container).render(<PanelApp />);
