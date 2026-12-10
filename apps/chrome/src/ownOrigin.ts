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
type FrameTree = { frame?: { url?: string, urlFragment?: string }, childFrames?: FrameTree[] };

// The addresses a client may send a tab or a frame to: web pages, data and a blank page. Anything else (javascript:,
// file:, another extension's or Chrome's own pages) is refused before it runs, however its address was put together.
export function checkNavigationUrl(url: unknown): void {
  if (url === undefined || url === '')
    return;
  if (typeof url !== 'string' || isOwnPage(url))
    throw new Error(OWN_PAGE_ERROR);
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    throw new Error(`Not an address an agent may open: ${url.slice(0, 80)}`);
  }
  const blank = parsed.protocol === 'about:' && parsed.pathname === 'blank';
  if (!blank && !['http:', 'https:', 'data:'].includes(parsed.protocol))
    throw new Error(`An agent may open only web pages (http, https), data and about:blank, not ${parsed.protocol}`);
}

// Whether a tab's frames include one of the extension's pages, at any depth.
export function frameTreeHasOwnPage(tree: FrameTree | undefined): boolean {
  if (!tree)
    return false;
  if (isOwnPage(tree.frame?.url))
    return true;
  return (tree.childFrames ?? []).some(frameTreeHasOwnPage);
}

// A command that would take a tab, or a frame in it, to one of the extension's pages.
export async function checkOwnPageCommand(method: string, params: any, history: () => Promise<History>): Promise<void> {
  switch (method) {
    case 'Page.navigate':
    case 'Target.createTarget':
      checkNavigationUrl(params?.url);
      return;
    case 'Page.navigateToHistoryEntry': {
      const entry = (await history()).entries?.find(entry => entry.id === params?.entryId);
      if (!entry)
        throw new Error(OWN_PAGE_ERROR);
      checkNavigationUrl(entry.url);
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

