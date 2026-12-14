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
// Modified by Fleetlayer (2026): an agent closing a tab the person gave it lets go of it; an agent's first new tab
// closes the blank tab it was given if it never used it; a tab Chrome detached for a moment attaches again when the
// client asks (sc-11973), and the client hears why a tab was detached; no command takes a tab to the extension's own
// pages (sc-12017); the client can let go of a tab it holds (sc-12203), or detach it for a moment and keep it.


import { checkOwnPageCommand } from './ownOrigin';
import { checkCdpMethod } from './cdpPolicy';
import { isPersonsTab } from './sessions';

import type { ClientChannel } from './channel';
import type { OwnedTab } from './ownedTab';
import type { TabRegistry } from './tabRegistry';
import type { SessionOptions } from './types';

type CDPCommand = {
  id: number;
  method: string;
  params?: any;
  sessionId?: string;
};

type Target = {
  tab: OwnedTab;
  sessionId: string;
  targetInfo: { targetId: string };
  // Sessions of the workers and the frames of the tab. Chrome gives their ids.
  childSessionIds: Set<string>;
};

// One connected client. The client sends CDP commands and gets CDP events, as if it is connected to a browser
// that has only the tabs of this client. Each attached tab is a target with a session.
// This class is the only one that sends the commands of a client to Chrome, for all protocol versions.
export class ClientSession {
  readonly options: SessionOptions;
  private _channel: ClientChannel;
  private _registry: TabRegistry;
  private _attachableTabIds = new Set<number>();
  private _targets = new Map<number, Target>();
  // Attaches under way, so two (the client's and the extension's own announcement) never race for one tab.
  private _attaching = new Map<number, Promise<Target>>();
  private _autoAttach = false;
  private _lastSessionId = 0;
  private _didInitialize!: () => void;
  // The client gets no response before its first tabs are known.
  private _initialized = new Promise<void>(resolve => this._didInitialize = resolve);

  // True when the tabs of the session close with it.
  closesTabs = false;

  // Fleetlayer: the blank tab the connect page became, the client's first tab, until it opens a tab of its own.
  blankTabId: number | undefined;

  onClose?: () => void;

  constructor(channel: ClientChannel, registry: TabRegistry, options: SessionOptions) {
    this.options = options;
    this._channel = channel;
    this._registry = registry;
    this._channel.onMessage = message => void this._handleMessage(message);
    this._channel.onClose = () => this.onClose?.();
  }

  close(reason: string): void {
    this._channel.close(reason);
  }

  didInitialize(): void {
    this._didInitialize();
  }

  tabClaimed(tab: chrome.tabs.Tab): void {
    this._attachableTabIds.add(tab.id!);
    if (this._autoAttach)
      void this._attach(tab.id!).catch(() => {});
  }

  // The client lost the tab, the tab closed, or Chrome detached the debugger. `reason` is Chrome's (target_closed,
  // canceled_by_user), or `released` when the extension let go of the tab (it left the group, another client has it).
  tabDetached(tabId: number, reason = 'target_closed'): void {
    this._attachableTabIds.delete(tabId);
    const target = this._targets.get(tabId);
    if (!target)
      return;
    this._targets.delete(tabId);
    this._channel.send({
      method: 'Target.detachedFromTarget',
      // `detachReason` is Fleetlayer's: CDP's event has no reason, and the version 2 layer passes it on.
      params: { sessionId: target.sessionId, targetId: target.targetInfo.targetId, detachReason: reason },
    });
  }

  cdpEvent(source: chrome.debugger.DebuggerSession, method: string, params?: any): void {
    const target = this._targets.get(source.tabId!);
    if (!target)
      return;
    if (method === 'Target.attachedToTarget')
      target.childSessionIds.add(params.sessionId);
    else if (method === 'Target.detachedFromTarget')
      target.childSessionIds.delete(params.sessionId);
    this._channel.send({ sessionId: source.sessionId ?? target.sessionId, method, params });
  }

  private async _handleMessage({ id, method, params, sessionId }: CDPCommand): Promise<void> {
    try {
      await this._initialized;
      const result = await this._handleCommand(method, params, sessionId);
      this._channel.send({ id, sessionId, result: result ?? {} });
    } catch (error: any) {
      this._channel.send({ id, sessionId, error: cdpError(error) });
    }
  }

  private async _handleCommand(method: string, params: any, sessionId: string | undefined): Promise<unknown> {
    switch (method) {
      case 'Browser.getVersion':
        return { protocolVersion: '1.3', product: 'Chrome/Extension-Bridge', userAgent: 'CDP-Bridge-Server/1.0.0' };
      case 'Browser.setDownloadBehavior':
        return {};
      case 'Target.setAutoAttach':
        if (sessionId)
          break;
        this._autoAttach = true;
        await Promise.all([...this._attachableTabIds].map(tabId => this._attach(tabId).catch(() => {})));
        return {};
      case 'Target.getTargetInfo':
        // Playwright sends this command after Target.setAutoAttach, when the client can have no attached tab.
        if (sessionId)
          break;
        return {};
      case 'Fleetlayer.reattachTab':
        if (sessionId)
          break;
        return await this._reattach(params?.tabId);
      case 'Fleetlayer.releaseTab':
        if (sessionId)
          break;
        return await this._release(params?.tabId);
      case 'Fleetlayer.detachTab':
        if (sessionId)
          break;
        return await this._detach(params?.tabId);
      case 'Target.createTarget':
        await checkOwnPageCommand(method, params, async () => ({}));
        return await this._createTarget(params?.url, params?.background);
      case 'Target.closeTarget':
        return await this._closeTarget(params?.targetId);
      case 'Page.bringToFront':
      case 'Target.activateTarget':
        if (this.options.background)
          return {};
        break;
    }
    checkCdpMethod(method);
    const target = this._targetForSession(method, sessionId);
    const viaSession = target.sessionId === sessionId ? undefined : sessionId;
    await checkOwnPageCommand(method, params, async () => await target.tab.sendCommand(viaSession, 'Page.getNavigationHistory') as any);
    return await target.tab.sendCommand(target.sessionId === sessionId ? undefined : sessionId, method, params);
  }

  private async _createTarget(url: string | undefined, background: boolean | undefined): Promise<{ targetId: string }> {
    const tab = await chrome.tabs.create({ url, active: !this.options.background && !background });
    if (this._channel.closed)
      throw new Error('Client disconnected');
    // The response announces the tab to the client.
    this._registry.claim(tab, this, { announce: false });
    this._attachableTabIds.add(tab.id!);
    const target = await this._attach(tab.id!);
    await this._closeUnusedBlankTab(tab.id!);
    return { targetId: target.targetInfo.targetId };
  }

  // Fleetlayer: a client that opens a tab before using the blank one it was given (Playwright MCP's `browser_tabs`
  // `new`) would leave that blank tab beside its real one, so it closes, after the new tab has joined the group.
  // Closing the group's last tab would close the group, so this waits (a moment at most) for the new tab to join it.
  private async _closeUnusedBlankTab(newTabId: number): Promise<void> {
    const tabId = this.blankTabId;
    this.blankTabId = undefined;
    if (tabId === undefined || this._registry.ownedTab(tabId)?.session !== this)
      return;
    const tab = await chrome.tabs.get(tabId).catch(() => undefined);
    if (tab?.url !== 'about:blank' || tab.pendingUrl)
      return;
    for (let i = 0; i < 20 && tab.groupId >= 0; i++) {
      const created = await chrome.tabs.get(newTabId).catch(() => undefined);
      if (!created || created.groupId === tab.groupId)
        break;
      await new Promise(resolve => setTimeout(resolve, 100));
    }
    await chrome.tabs.remove(tabId).catch(() => {});
  }

  private async _closeTarget(targetId: string | undefined): Promise<{ success: boolean }> {
    const target = this._findTarget(target => target.targetInfo.targetId === targetId);
    if (!target)
      return { success: false };
    // Fleetlayer: a tab the person gave the agent stays open, out of its group: the agent lets go of it.
    if (await isPersonsTab(target.tab.tabId)) {
      const tabId = target.tab.tabId;
      await this._registry.release(tabId);
      await chrome.tabs.ungroup(tabId).catch(() => {});
      return { success: true };
    }
    await chrome.tabs.remove(target.tab.tabId);
    return { success: true };
  }

  // A command with no session is for the browser. Chrome needs a tab for each command, and the result does not depend on the tab.
  private _targetForSession(method: string, sessionId: string | undefined): Target {
    if (!sessionId) {
      const [target] = this._targets.values();
      if (!target)
        throw new Error(`No attached tab to forward browser-level command: ${method}`);
      return target;
    }
    const target = this._findTarget(target => target.sessionId === sessionId || target.childSessionIds.has(sessionId));
    if (!target)
      throw new Error(`No tab found for sessionId: ${sessionId}`);
    return target;
  }

  // Fleetlayer (sc-11973): a tab of this client's that Chrome detached for a moment (another extension's frame in it, a
  // password manager filling a sign-in) stays the client's, and attaches again when the client asks: Chrome's own
  // error while the tab is still taken, "No tab" once it has closed. The node's browser bridge asks, and replays its
  // setup into the tab, so the agent keeps its page.
  private async _reattach(tabId: unknown): Promise<object> {
    if (typeof tabId !== 'number')
      throw new Error('No tab id');
    if (!await chrome.tabs.get(tabId).catch(() => undefined))
      throw new Error(`No tab with given id ${tabId}.`);
    await this._attach(tabId);
    this._attachableTabIds.add(tabId);
    return {};
  }

  // Fleetlayer: the node's browser bridge lets go of a tab for a moment when the tab doesn't answer after an attach
  // (another extension's frame still in it), then attaches it again with Fleetlayer.reattachTab. The debugger detaches
  // and the tab stays the client's. The client hears the detach with the reason `detached`.
  private async _detach(tabId: unknown): Promise<object> {
    if (typeof tabId !== 'number')
      throw new Error('No tab id');
    const tab = this._registry.ownedTab(tabId);
    if (tab?.session !== this)
      throw new Error(`Tab ${tabId} is not owned by this client`);
    await tab.detach();
    this.tabDetached(tabId, 'detached');
    return {};
  }

  // Fleetlayer (sc-12203): the node's browser bridge leaves a tab open for the person when the agent closes one it
  // showed them or one they were using. It lets go of the tab here too, as an agent closing a tab the person gave it
  // does: the tab is no longer this client's, its debugger detaches and it leaves the agent's group. Otherwise the tab
  // would still be the agent's in the extension, and a restarted bridge, which no longer knows it let go, could use it.
  private async _release(tabId: unknown): Promise<object> {
    if (typeof tabId !== 'number')
      throw new Error('No tab id');
    if (this._registry.ownerOf(tabId) !== this)
      throw new Error(`Tab ${tabId} is not owned by this client`);
    await this._registry.release(tabId);
    await chrome.tabs.ungroup(tabId).catch(() => {});
    return {};
  }

  private async _attach(tabId: number): Promise<Target> {
    const existing = this._targets.get(tabId);
    if (existing)
      return existing;
    const pending = this._attaching.get(tabId);
    if (pending)
      return await pending;
    const attaching = this._attachOnce(tabId);
    this._attaching.set(tabId, attaching);
    try {
      return await attaching;
    } finally {
      this._attaching.delete(tabId);
    }
  }

  private async _attachOnce(tabId: number): Promise<Target> {
    const tab = this._registry.ownedTab(tabId);
    if (tab?.session !== this)
      throw new Error(`Tab ${tabId} is not owned by this client`);
    await tab.attach('1.3');
    const { targetInfo } = await tab.sendCommand(undefined, 'Target.getTargetInfo') as { targetInfo: { targetId: string } };
    // The client can lose the tab during the attach. It then gets no target, because no detach event follows.
    if (this._registry.ownedTab(tabId) !== tab)
      throw new Error(`Tab ${tabId} is not owned by this client`);
    const target: Target = { tab, sessionId: `pw-tab-${++this._lastSessionId}`, targetInfo, childSessionIds: new Set() };
    this._targets.set(tabId, target);
    this._channel.send({
      method: 'Target.attachedToTarget',
      // `tabId` is not in CDP. It is the id of the tab in the chrome.tabs API.
      params: { sessionId: target.sessionId, targetInfo: { ...targetInfo, attached: true, tabId }, waitingForDebugger: false },
    });
    return target;
  }

  private _findTarget(predicate: (target: Target) => boolean): Target | undefined {
    return [...this._targets.values()].find(predicate);
  }
}

// chrome.debugger gives the CDP error as JSON in the message.
function cdpError(error: Error): { code?: number, message: string } {
  try {
    const { code, message } = JSON.parse(error.message);
    if (typeof message === 'string')
      return { code, message };
  } catch {
  }
  return { message: error.message };
}
