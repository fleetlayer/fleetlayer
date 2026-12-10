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
// Modified by Fleetlayer (2026): Fleetlayer's wording; its styles moved into common.css.

import React, { useCallback, useEffect, useState } from 'react';
import { Button } from './tabItem';

// Fleetlayer: the token is shown and copied bare, exactly what the browser tool's token file holds; and the extension
// notes once an agent has connected with it, so the side panel stops leading with it.
const TOKEN_KEY = 'auth-token';
export const TOKEN_USED_KEY = 'auth-token-used';

export const tokenUsed = (): boolean => localStorage.getItem(TOKEN_USED_KEY) === '1';
export const markTokenUsed = (): void => localStorage.setItem(TOKEN_USED_KEY, '1');

// The token and a way to rotate it, kept in step across the extension's pages (the panel and the manage page).
export function useAuthToken(): [string, () => void] {
  const [token, setToken] = useState<string>(getOrCreateAuthToken);
  useEffect(() => {
    const onStorage = (e: StorageEvent) => {
      if (e.key === TOKEN_KEY)
        setToken(getOrCreateAuthToken());
    };
    window.addEventListener('storage', onStorage);
    return () => window.removeEventListener('storage', onStorage);
  }, []);
  const rotate = useCallback(() => {
    const newToken = generateAuthToken();
    localStorage.setItem(TOKEN_KEY, newToken);
    localStorage.removeItem(TOKEN_USED_KEY);
    setToken(newToken);
  }, []);
  return [token, rotate];
}

// Where Fleetlayer's guide keeps it: the setting `token_file:` names it on the browser tool.
export const TOKEN_FILE = '~/.config/fleetlayer/browser-token';
const GUIDE = 'https://fleetlayer.ai/docs/guides/browser/';

// What to do with the token, in the same words everywhere it's shown.
export const TokenHint: React.FC = () => (
  <p className='token-hint'>Paste it to the agent setting up your browser tool. It saves it in <code>{TOKEN_FILE}</code>,
    and then your agents connect without asking you each time. <a href={GUIDE} target='_blank' rel='noreferrer'>How it's set up</a></p>
);

export const ROTATE_NOTE = 'A new token makes this one invalid. Agents already connected stay connected until you disconnect them.';

export const TokenField: React.FC<{ token: string }> = ({ token }) => {
  const [copied, setCopied] = useState<'yes' | 'failed'>();
  useEffect(() => setCopied(undefined), [token]);
  useEffect(() => {
    if (copied !== 'yes')
      return;
    const timeout = setTimeout(() => setCopied(undefined), 2000);
    return () => clearTimeout(timeout);
  }, [copied]);
  const copy = () => navigator.clipboard.writeText(token).then(() => setCopied('yes'), () => setCopied('failed'));
  return (
    <div className='token-field'>
      <code className='auth-token-code' aria-label='Browser tool token'>{token}</code>
      <button type='button' className='btn btn-primary' onClick={copy}>
        {copied === 'yes' ? 'Copied' : copied === 'failed' ? "Couldn't copy" : 'Copy'}
      </button>
    </div>
  );
};

export const AuthTokenSection: React.FC = () => {
  const [token, rotate] = useAuthToken();
  return (
    <div className='card'>
      <div className='card-header'>
        <h2 className='card-title'>Browser tool token</h2>
      </div>
      <div className='card-body'>
        <div className='muted'><TokenHint /></div>
        <TokenField token={token} />
      </div>
      <div className='card-footer'>
        <div className='muted'>{ROTATE_NOTE}</div>
        <Button variant='default' onClick={rotate}>Rotate token</Button>
      </div>
    </div>
  );
};

function generateAuthToken(): string {
  // Generate a cryptographically secure random token
  const array = new Uint8Array(32);
  crypto.getRandomValues(array);
  // Convert to base64 and make it URL-safe
  return btoa(String.fromCharCode.apply(null, Array.from(array)))
      .replace(/[+/=]/g, match => {
        switch (match) {
          case '+': return '-';
          case '/': return '_';
          case '=': return '';
          default: return match;
        }
      });
}

export const getOrCreateAuthToken = (): string => {
  let token = localStorage.getItem(TOKEN_KEY);
  if (!token) {
    token = generateAuthToken();
    localStorage.setItem(TOKEN_KEY, token);
  }
  return token;
};
