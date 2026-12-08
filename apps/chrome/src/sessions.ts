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

import type { TabRegistry } from './tabRegistry';

const STORAGE_KEY = 'fleetlayerGroupSessions';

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
