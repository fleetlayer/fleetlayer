// Uploads Fleetlayer for Chrome's store zip (fleetlayer-chrome-store-<version>.zip, from package.mjs) to the Chrome Web
// Store and submits it for review, through the store's API (v2). Release builds run it (release.yml's chrome-store job),
// signed in as the publisher's service account through workload identity federation: no key or token is kept anywhere.
//
//   node scripts/store-publish.mjs <zip>             dry run: checks the zip and says what it would do; with a token,
//                                                    also shows the item's status in the store
//   node scripts/store-publish.mjs <zip> --submit    uploads it, waits for the store to take it, and submits it for review
//
// Environment: CWS_PUBLISHER_ID (the publisher's ID, from the developer dashboard's address), CWS_ITEM_ID (default:
// the store's Fleetlayer for Chrome), CWS_ACCESS_TOKEN (an OAuth access token with the chromewebstore scope; needed
// with --submit). The store publishes the update once its review passes, with the item's visibility as it stands.
// Listing text, screenshots and privacy answers change only in the developer dashboard: the API can't set them.
import { readFileSync } from 'node:fs';
import { basename } from 'node:path';
import { inflateRawSync } from 'node:zlib';
import { setTimeout as sleep } from 'node:timers/promises';

const STORE_ITEM_ID = 'lamdjhdobhfnkjjnodkjlibipgeeafig';
const API = 'https://chromewebstore.googleapis.com';

const args = process.argv.slice(2);
const submit = args.includes('--submit');
const path = args.find(a => !a.startsWith('--'));
if (!path || args.some(a => a.startsWith('--') && a !== '--submit')) {
  console.error('usage: node scripts/store-publish.mjs <fleetlayer-chrome-store-VERSION.zip> [--submit]');
  process.exit(2);
}

const fail = message => {
  console.error(`store-publish: ${message}`);
  process.exit(1);
};

// The zip must be the store build: its name and its manifest's version agree, and its manifest has no key (the store
// refuses one, and the folder build's key would give the item Playwright's ID).
const bytes = readFileSync(path);
const version = basename(path).match(/^fleetlayer-chrome-store-([0-9.]+)\.zip$/)?.[1];
if (!version)
  fail(`${basename(path)} isn't a store build: expected fleetlayer-chrome-store-<version>.zip`);
const manifest = JSON.parse(zipEntry(bytes, 'manifest.json'));
if (manifest.version !== version)
  fail(`the zip's manifest says version ${manifest.version}, its name ${version}`);
if ('key' in manifest)
  fail("the zip's manifest has a key: that's the folder build, not the store's");

const publisher = process.env.CWS_PUBLISHER_ID?.trim();
const item = process.env.CWS_ITEM_ID?.trim() || STORE_ITEM_ID;
const token = process.env.CWS_ACCESS_TOKEN?.trim();
if (!publisher && (submit || token))
  fail('CWS_PUBLISHER_ID is not set');
if (submit && !token)
  fail('--submit needs CWS_ACCESS_TOKEN');
const itemPath = `publishers/${publisher}/items/${item}`;

async function call(method, url, body, contentType) {
  const res = await fetch(url, {
    method,
    headers: { authorization: `Bearer ${token}`, ...(contentType ? { 'content-type': contentType } : {}) },
    body,
  });
  const text = await res.text();
  let json;
  try { json = JSON.parse(text); } catch { json = undefined; }
  if (!res.ok)
    fail(`${method} ${url.replace(API, '')} answered ${res.status}: ${json?.error?.message ?? text.slice(0, 500)}`);
  return json ?? {};
}

const fetchStatus = () => call('GET', `${API}/v2/${itemPath}:fetchStatus`);

function describe(status) {
  const revision = r => r ? `${r.state}${r.distributionChannels?.length ? ` (${r.distributionChannels.map(c => c.crxVersion).join(', ')})` : ''}` : 'none';
  return `published ${revision(status.publishedItemRevisionStatus)}, submitted ${revision(status.submittedItemRevisionStatus)}`
    + (status.takenDown ? ', taken down' : '') + (status.warned ? ', warned' : '');
}

console.log(`Fleetlayer for Chrome ${version}: ${basename(path)}, ${bytes.length} bytes, item ${item}`);
if (!submit) {
  if (token)
    console.log(`In the store: ${describe(await fetchStatus())}`);
  console.log('Dry run: --submit uploads it and submits it for review.');
  process.exit(0);
}

console.log(`Before: ${describe(await fetchStatus())}`);
const upload = await call('POST', `${API}/upload/v2/${itemPath}:upload`, bytes, 'application/zip');
let state = upload.uploadState;
// A large upload is processed after the call returns: the store says when it's done in the item's status.
for (let i = 0; state === 'IN_PROGRESS' && i < 60; i++) {
  await sleep(5000);
  state = (await fetchStatus()).lastAsyncUploadState;
}
if (state !== 'SUCCEEDED')
  fail(`the store didn't take the upload (${state ?? 'no upload state'}): ${JSON.stringify(upload)}`);
console.log(`Uploaded ${upload.crxVersion ?? version}.`);

const published = await call('POST', `${API}/v2/${itemPath}:publish`, JSON.stringify({ publishType: 'DEFAULT_PUBLISH' }), 'application/json');
console.log(`Submitted for review: ${published.state ?? 'no state given'}. It's published once the review passes.`);
for (const warning of published.warningInfo?.warnings ?? [])
  console.log(`::warning::Chrome Web Store: ${JSON.stringify(warning)}`);

// One file out of a zip, read through its central directory (package.mjs writes stored or deflated entries).
function zipEntry(zip, wanted) {
  let end = zip.length - 22;
  while (end >= 0 && zip.readUInt32LE(end) !== 0x06054b50)
    end--;
  if (end < 0)
    fail(`${basename(path)} isn't a zip`);
  let at = zip.readUInt32LE(end + 16);
  for (let n = zip.readUInt16LE(end + 10); n > 0; n--) {
    const method = zip.readUInt16LE(at + 10);
    const size = zip.readUInt32LE(at + 20);
    const nameLength = zip.readUInt16LE(at + 28);
    const skip = nameLength + zip.readUInt16LE(at + 30) + zip.readUInt16LE(at + 32);
    const local = zip.readUInt32LE(at + 42);
    if (zip.toString('utf8', at + 46, at + 46 + nameLength) === wanted) {
      const start = local + 30 + zip.readUInt16LE(local + 26) + zip.readUInt16LE(local + 28);
      const data = zip.subarray(start, start + size);
      return (method === 8 ? inflateRawSync(data) : data).toString('utf8');
    }
    at += 46 + skip;
  }
  fail(`${basename(path)} has no ${wanted}`);
}
