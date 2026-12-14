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
// Modified by Fleetlayer (2026): Fleetlayer's badge colour and wording; Chrome's detach reason goes to the client;
// never the extension's own pages (sc-12017).


import { OWN_PAGE_ERROR, frameTreeHasOwnPage, isOwnPage } from './ownOrigin';

import type { ClientSession } from './clientSession';

const NON_DEBUGGABLE_SCHEMES = ['chrome:', 'edge:', 'devtools:'];
const REANNOUNCE_DELAY_MS = 150;
const REANNOUNCE_COOLDOWN_MS = 3000;

export function isDebuggableUrl(url: string | undefined): boolean {
  return !NON_DEBUGGABLE_SCHEMES.some(scheme => url?.startsWith(scheme)) && !isOwnPage(url);
}

// How long a command waits for the page's frame tree before it goes on without it. Going on without the tree weakens
// nothing only because manifest.json lists no web_accessible_resources: no web page can frame one of the extension's
// pages, so a tab whose tree never answers can't hold one in a frame. Adding web_accessible_resources means reviewing
// this guard again; `scripts/lint chrome` fails until then (sc-12557).
const FRAME_TREE_WAIT_MS = 1000;

// The promise's answer, or undefined once `ms` have passed without one.
function withinTime<T>(promise: Promise<T>, ms: number): Promise<T | undefined> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const late = new Promise<undefined>(resolve => { timer = setTimeout(() => resolve(undefined), ms); });
  return Promise.race([promise, late]).finally(() => clearTimeout(timer));
}

export class OwnedTab {
  readonly tabId: number;
  readonly session: ClientSession;
  private _announced: boolean;
  private _attached = false;
  // Fleetlayer: the registry lets go of a tab that turns out to be on one of the extension's own pages, and marks it at
  // once (`tainted`), so no command reaches it and no event leaves it while that's under way.
  onOwnPage?: () => void;
  tainted = false;
  private _disposed = false;
  private _lastReannounceTime = 0;

  constructor(tab: chrome.tabs.Tab, session: ClientSession, announce: boolean) {
    this.tabId = tab.id!;
    this.session = session;
    this._announced = !announce;
  }

  async attach(requiredVersion: string): Promise<void> {
    await this._refuseOwnPage();
    await chrome.debugger.attach({ tabId: this.tabId }, requiredVersion);
    if (this._disposed) {
      await this._detachDebugger();
      throw new Error(`Tab ${this.tabId} is not owned by this client`);
    }
    this._setAttached(true);
  }

  async sendCommand(cdpSessionId: string | undefined, method: string, params?: { [key: string]: unknown }): Promise<unknown> {
    await this._refuseOwnPage();
    // Its frames too, at any depth: a frame on one of the pages taints the whole tab, whichever session the command is for.
    // It fails open (no answer, no check), and the top-level tree may not list an out-of-process frame's address: for
    // those, the events hold (Page.frameNavigated, Target.attachedToTarget and targetInfoChanged taint the tab first).
    // The page's own renderer answers it, so a page whose script keeps its main thread busy never does: waited on for
    // FRAME_TREE_WAIT_MS at most, or the agent could never leave such a page (sc-12551). Chrome navigates a busy page.
    const frames = await withinTime(chrome.debugger.sendCommand({ tabId: this.tabId }, 'Page.getFrameTree'), FRAME_TREE_WAIT_MS).catch(() => undefined) as { frameTree?: Parameters<typeof frameTreeHasOwnPage>[0] } | undefined;
    if (frameTreeHasOwnPage(frames?.frameTree)) {
      this.onOwnPage?.();
      throw new Error(OWN_PAGE_ERROR);
    }
    if (this.tainted)
      throw new Error(OWN_PAGE_ERROR);
    const target = cdpSessionId ? { tabId: this.tabId, sessionId: cdpSessionId } : { tabId: this.tabId };
    return await chrome.debugger.sendCommand(target, method, params);
  }

  // Before every attach and command: a tab on one of the extension's own pages, or on its way there, is refused, and
  // one already there is let go of.
  private async _refuseOwnPage(): Promise<void> {
    if (this.tainted)
      throw new Error(OWN_PAGE_ERROR);
    const tab = await chrome.tabs.get(this.tabId).catch(() => undefined);
    if (isOwnPage(tab?.url))
      this.onOwnPage?.();
    if (isOwnPage(tab?.url) || isOwnPage(tab?.pendingUrl))
      throw new Error(OWN_PAGE_ERROR);
  }

  // Fleetlayer: the client lets go of the tab for a moment, and keeps it. It's announced again as a detached tab is,
  // and the client can attach it again.
  async detach(): Promise<void> {
    if (!this._attached)
      return;
    this._setAttached(false);
    await this._detachDebugger();
  }

  async dispose(): Promise<void> {
    this._disposed = true;
    if (!this._attached)
      return;
    this._setAttached(false);
    await this._detachDebugger();
  }

  didNavigate(tab: chrome.tabs.Tab): void {
    // Chrome resets the badge of a tab on navigation.
    if (this._attached)
      showBadge(this.tabId, true);
    this.announce(tab);
  }

  didReceiveDebuggerEvent(source: chrome.debugger.DebuggerSession, method: string, params?: object): void {
    if (this._attached)
      this.session.cdpEvent(source, method, params);
  }

  didDetachDebugger(reason: string): void {
    this._setAttached(false);
    this.session.tabDetached(this.tabId, reason);
    // Chrome reports target_closed for a tab that stays open, for example when a subframe goes to an unknown scheme.
    if (reason === 'target_closed')
      this._reannounceLater();
  }

  private _reannounceLater(): void {
    const now = Date.now();
    if (now - this._lastReannounceTime < REANNOUNCE_COOLDOWN_MS)
      return;
    this._lastReannounceTime = now;
    setTimeout(async () => {
      const tab = await chrome.tabs.get(this.tabId).catch(() => undefined);
      if (tab && !this._disposed)
        this.announce(tab);
    }, REANNOUNCE_DELAY_MS);
  }

  // The debugger is attached to each tab that is announced to the client.
  announce(tab: chrome.tabs.Tab): void {
    if (this._announced || !isDebuggableUrl(tab.url))
      return;
    this._announced = true;
    this.session.tabClaimed(tab);
  }

  private _setAttached(attached: boolean): void {
    this._attached = attached;
    // A detached tab is announced again when the client can attach to it.
    if (!attached)
      this._announced = false;
    showBadge(this.tabId, attached);
  }

  private async _detachDebugger(): Promise<void> {
    await chrome.debugger.detach({ tabId: this.tabId }).catch(() => {});
  }
}

// A new service worker has no clients, so the debuggers that the previous one left attached have no owner.
export async function detachDebuggersOfPreviousServiceWorker(): Promise<void> {
  const targets = await chrome.debugger.getTargets();
  await Promise.all(targets.map(async ({ tabId, attached }) => {
    if (tabId === undefined || !attached)
      return;
    // The detach fails for the debugger of another tool, which stays attached.
    await chrome.debugger.detach({ tabId }).then(() => showBadge(tabId, false), () => {});
  }));
}

function showBadge(tabId: number, attached: boolean): void {
  const updates = attached ? [
    chrome.action.setBadgeText({ tabId, text: '✓' }),
    chrome.action.setBadgeBackgroundColor({ tabId, color: '#2f5fe0' }),
    chrome.action.setTitle({ tabId, title: 'An agent is using this tab' }),
  ] : [
    chrome.action.setBadgeText({ tabId, text: '' }),
    chrome.action.setTitle({ tabId, title: '' }),
  ];
  // The tab can be closed already.
  void Promise.all(updates).catch(() => {});
}
