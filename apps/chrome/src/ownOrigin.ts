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

// An agent never drives Fleetlayer for Chrome's own pages (sc-12017): its side panel, manage and connect pages, its
// service worker. Chrome lets this extension's debugger into them, and a script there has the extension's rights:
// every tab's debugger, every site's cookies, the browser tool's token. Chrome keeps other extensions' pages from it
// by itself. So a command that would take a tab there is refused, and a tab that gets there by any route (a link the
// person follows, a history step) is let go of before the client hears of it.

export const OWN_PAGE_ERROR = "An agent can't use Fleetlayer for Chrome's own pages";

// Whether an address is one of this extension's own, however it's written.
export function isOwnPage(url: unknown): boolean {
  if (typeof url !== 'string')
    return false;
  const id = chrome.runtime.id;
  if (url.toLowerCase().replace(/[\s\\]/g, '').includes(`chrome-extension://${id}`))
    return true;
  try {
    const parsed = new URL(url);
    return parsed.protocol === 'chrome-extension:' && parsed.hostname === id;
  } catch {
    return false;
  }
}

type History = { entries?: { id: number, url: string }[] };

// A command that would take a tab, or a frame in it, to one of the extension's pages.
export async function checkOwnPageCommand(method: string, params: any, history: () => Promise<History>): Promise<void> {
  switch (method) {
    case 'Page.navigate':
    case 'Target.createTarget':
      if (isOwnPage(params?.url))
        throw new Error(OWN_PAGE_ERROR);
      return;
    case 'Page.navigateToHistoryEntry': {
      const entry = (await history()).entries?.find(entry => entry.id === params?.entryId);
      if (!entry || isOwnPage(entry.url))
        throw new Error(OWN_PAGE_ERROR);
      return;
    }
  }
}

// Whether an event from a tab says it, a frame in it, or one of its targets is on one of the extension's pages. Not an
// execution context's origin: an about:blank the extension navigated (the blank tab a client is given, once its
// connect page) reports the extension as its origin, yet it is an opaque origin with none of the extension's APIs.
export function eventShowsOwnPage(method: string, params: any): boolean {
  switch (method) {
    case 'Page.frameNavigated':
      return isOwnPage(params?.frame?.url);
    case 'Page.navigatedWithinDocument':
      return isOwnPage(params?.url);
    case 'Target.attachedToTarget':
    case 'Target.targetCreated':
    case 'Target.targetInfoChanged':
      return isOwnPage(params?.targetInfo?.url);
  }
  return false;
}

