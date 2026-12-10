/**
 * Copyright (c) Microsoft Corporation.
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
// Modified by Fleetlayer (2026): a client's blank tab is a new tab, never its connect page sent to about:blank
// (sc-12017).


import { ChromeListeners } from './chromeListeners';
import { isDebuggableUrl } from './ownedTab';

import type { ClientSession } from './clientSession';
import type { TabGroupManager } from './tabGroupManager';
import type { TabRegistry } from './tabRegistry';
import type { Candidates, Selection } from './types';

const BLANK_URL = 'about:blank';

export class TabPicker {
  private _registry: TabRegistry;
  private _groups: TabGroupManager;

  constructor(registry: TabRegistry, groups: TabGroupManager) {
    this._registry = registry;
    this._groups = groups;
  }

  async candidates(): Promise<Candidates> {
    const [allTabs, groups] = await Promise.all([chrome.tabs.query({}), this._groups.unclaimedGroups()]);
    const isFree = (tab: chrome.tabs.Tab) => this._registry.isFree(tab.id!);
    return {
      // A group is taken as a whole, so all its tabs must be free.
      groups: groups.map(group => ({
        id: group.id,
        title: group.title ?? '',
        color: group.color,
        tabs: allTabs.filter(tab => tab.groupId === group.id),
      })).filter(group => group.tabs.every(isFree)),
      tabs: allTabs.filter(tab => isFree(tab) && isDebuggableUrl(tab.url)),
    };
  }

  async apply(selection: Selection, session: ClientSession, connectTabId: number): Promise<chrome.tabs.Tab[]> {
    const tabs = await this._selectedTabs(selection, session, connectTabId);
    for (const tab of tabs)
      this._registry.claim(tab, session);
    return tabs;
  }

  private async _selectedTabs(selection: Selection, session: ClientSession, connectTabId: number): Promise<chrome.tabs.Tab[]> {
    if (selection.groupId !== undefined) {
      const { groups } = await this.candidates();
      const group = groups.find(group => group.id === selection.groupId);
      if (!group)
        throw new Error('This tab group is already connected to another client');
      await this._groups.adopt(group.id, session);
      return group.tabs;
    }
    if (selection.tabIds?.length)
      return await Promise.all(selection.tabIds.map(tabId => chrome.tabs.get(tabId)));
    return [await openBlankTab(connectTabId)];
  }
}

// Fleetlayer (sc-12017): a new blank tab beside the connect page, which then closes (ConnectionBroker._show). Never the
// connect page sent to about:blank: a blank page the extension navigated takes the extension as its origin's precursor,
// and script in it could frame or open the extension's own pages, with the extension's rights. Given when it has
// loaded, so the client never gets a tab that's still starting.
async function openBlankTab(connectTabId: number): Promise<chrome.tabs.Tab> {
  const connect = await chrome.tabs.get(connectTabId).catch(() => undefined);
  if (!connect)
    throw new Error('User closed the connect page');
  const listeners = new ChromeListeners();
  let tabId: number | undefined;
  const loaded = new Promise<chrome.tabs.Tab>(resolve => {
    listeners.add(chrome.tabs.onUpdated, (updatedTabId, changeInfo, tab) => {
      if (updatedTabId === tabId && tab.url === BLANK_URL && tab.status === 'complete')
        resolve(tab);
    });
  });
  listeners.setEnabled(true);
  try {
    const tab = await chrome.tabs.create({ windowId: connect.windowId, index: connect.index + 1, active: connect.active, url: BLANK_URL });
    tabId = tab.id;
    if (tab.status === 'complete' && tab.url === BLANK_URL)
      return tab;
    return await Promise.race([loaded, new Promise<chrome.tabs.Tab>(resolve => setTimeout(() => resolve(chrome.tabs.get(tab.id!)), 2000))]);
  } finally {
    listeners.setEnabled(false);
  }
}
