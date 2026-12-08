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

// Fleetlayer's own: which Fleetlayer session each tab belongs to, for the chat panel (docs/chrome.md).
//
// A connection's session comes from the Fleetlayer node that started it (`fleetlayerSession` on the connect page,
// `<tab>@<node>`), never from a tab group's title, which anyone can type. A tab belongs to the session that owns it
// now; a tab in a group whose agent has disconnected (the grey group it leaves) still belongs to that agent, so the
// person can tell it they're done there. What's kept lasts until Chrome restarts (group IDs don't outlive it).

import type { ClientSession } from './clientSession';
import type { TabRegistry } from './tabRegistry';

const STORAGE_KEY = 'fleetlayerGroupSessions';
const PERSONS_TABS_KEY = 'fleetlayerPersonsTabs';

// Tabs the person gave an agent: theirs, so an agent closing one lets go of it, and it stays open (clientSession.ts,
// tabGroupManager.ts).
export async function isPersonsTab(tabId: number): Promise<boolean> {
  const { [PERSONS_TABS_KEY]: tabs = [] } = await chrome.storage.session.get(PERSONS_TABS_KEY);
  return (tabs as number[]).includes(tabId);
}

async function markPersonsTab(tabId: number): Promise<void> {
  const { [PERSONS_TABS_KEY]: tabs = [] } = await chrome.storage.session.get(PERSONS_TABS_KEY);
  if (!(tabs as number[]).includes(tabId))
    await chrome.storage.session.set({ [PERSONS_TABS_KEY]: [...(tabs as number[]), tabId] });
}

export type TabContext = {
  // The session's address, `<tab>@<node>` (or `<session ID>@<node>`), when the tab is an agent's.
  session?: string;
  // Whether that agent is connected to the browser now.
  connected: boolean;
  url?: string;
  title?: string;
};

export class SessionDirectory {
  private _registry: TabRegistry;

  constructor(registry: TabRegistry) {
    this._registry = registry;
    // A connected session's tab joining a group: that group is the session's, also once the agent has gone.
    chrome.tabs.onUpdated.addListener((tabId, change) => {
      const session = this._registry.ownerOf(tabId)?.options.fleetlayerSession;
      if (session && change.groupId !== undefined && change.groupId >= 0)
        void this.remember(change.groupId, session);
    });
  }

  // Note the session of a group that holds a connected session's tabs.
  async remember(groupId: number, session: string): Promise<void> {
    const groups = await this._groups();
    if (groups[groupId] === session)
      return;
    groups[groupId] = session;
    await chrome.storage.session.set({ [STORAGE_KEY]: groups });
  }

  // The person invited `session` to a tab, from the panel, after the dashboard told that session (as them) it has the
  // tab. Connected now: the tab joins its tabs (and its group). Not connected: the tab goes in a grey group of its own
  // under the session's name, which its next connection takes (`invitedGroups`).
  async invite(tabId: number, url: string, session: string, live: ClientSession | undefined): Promise<void> {
    const tab = await chrome.tabs.get(tabId);
    // The agent was told about this page: a tab that has moved on since isn't the one it was told about.
    if (tab.url !== url)
      throw new Error('The tab changed: invite it again.');
    if (this._registry.ownerOf(tabId))
      throw new Error('An agent is using this tab already');
    await markPersonsTab(tabId);
    if (live) {
      this._registry.claim(tab, live);
      return;
    }
    // Its grey group, the one it left or an earlier invitation's, else a new one.
    const [waiting] = await this.invitedGroups(session);
    if (waiting !== undefined) {
      await chrome.tabs.group({ groupId: waiting, tabIds: [tabId] });
      return;
    }
    const groupId = await chrome.tabs.group({ tabIds: [tabId], createProperties: { windowId: tab.windowId } });
    // The title the session's next connection names its group with: its name, without the computer.
    const title = session.slice(0, session.lastIndexOf('@'));
    await chrome.tabGroups.update(groupId, { title, color: 'grey' });
    await this.remember(groupId, session);
  }

  // The grey groups the person put tabs in for `session` while it wasn't connected, which no one has taken since.
  async invitedGroups(session: string): Promise<number[]> {
    const groups = await this._groups();
    const ids = Object.entries(groups).filter(([, s]) => s === session).map(([id]) => Number(id));
    const live = await chrome.tabGroups.query({ color: 'grey' });
    return ids.filter(id => live.some(group => group.id === id));
  }

  async context(tabId: number): Promise<TabContext> {
    const tab = await chrome.tabs.get(tabId).catch(() => undefined);
    if (!tab)
      return { connected: false };
    const base = { url: tab.url, title: tab.title };
    const owner = this._registry.ownerOf(tabId)?.options.fleetlayerSession;
    if (owner) {
      if (tab.groupId >= 0)
        await this.remember(tab.groupId, owner);
      return { ...base, session: owner, connected: true };
    }
    if (tab.groupId < 0)
      return { ...base, connected: false };
    const groups = await this._groups();
    return { ...base, session: groups[tab.groupId], connected: false };
  }

  private async _groups(): Promise<Record<number, string>> {
    const { [STORAGE_KEY]: groups = {} } = await chrome.storage.session.get(STORAGE_KEY);
    return groups as Record<number, string>;
  }
}
