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
// Modified by Fleetlayer (2026): a session's name in its status, the session a connection is for, the panel's messages.


export type GroupColor = `${chrome.tabGroups.Color}`;

export type SessionOptions = {
  protocolVersion: number;
  clientName: string;
  tabGroup?: { title?: string, color?: string };
  background: boolean;
  closeTabsOnDisconnect: boolean;
  // Fleetlayer: the session this connection is for, as the Fleetlayer node named it (`<tab>@<node>`).
  fleetlayerSession?: string;
};

export type Selection = {
  groupId?: number;
  tabIds?: number[];
};

export type CandidateGroup = {
  id: number;
  title: string;
  color: GroupColor;
  tabs: chrome.tabs.Tab[];
};

export type Candidates = {
  groups: CandidateGroup[];
  tabs: chrome.tabs.Tab[];
};

export type SessionStatus = {
  id: number;
  clientName: string;
  // Fleetlayer: the session's name, its tab group's title.
  sessionName?: string;
  tabIds: number[];
};

export type PageMessage =
  | { type: 'connectionRequested', mcpRelayUrl: string }
  | { type: 'getCandidates' }
  | { type: 'connect', options: SessionOptions, selection: Selection }
  | { type: 'keepalive' }
  | { type: 'getStatus' }
  | { type: 'disconnect', sessionId: number }
  // Fleetlayer: what the chat panel shows for a tab.
  | { type: 'tabContext', tabId: number }
  // Fleetlayer: the person invited a session to a tab from the panel; the connect page looks for its invited group.
  | { type: 'inviteTab', tabId: number, session: string, url: string }
  | { type: 'invitedGroups', session: string };
