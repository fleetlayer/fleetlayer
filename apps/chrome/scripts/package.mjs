// Zips the built extension (dist/) twice, for a release:
// - fleetlayer-chrome-<version>.zip, for "Load unpacked": its manifest keeps the key, so Chrome gives it the ID
//   Playwright MCP opens;
// - fleetlayer-chrome-store-<version>.zip, for the Chrome Web Store, which takes no key and gives the extension an ID
//   of its own (the browser tool's default; FLEETLAYER_CHROME_EXTENSION names the unpacked one, docs/chrome.md).
// The version is Fleetlayer's (the workspace's Cargo.toml), so a release's extension carries the release's number.
// Written with Node's own zlib (no zip tool needed), files in name order and every time set to the same moment, so one
// build always zips to the same bytes.
import { readFileSync, readdirSync, statSync, writeFileSync } from 'node:fs';
import { dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { crc32, deflateRawSync } from 'node:zlib';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const dist = resolve(root, 'dist');
const version = readFileSync(resolve(root, '../../Cargo.toml'), 'utf8').match(/^version = "([0-9.]+)"$/m)?.[1];
if (!version) throw new Error("couldn't read the workspace's version from Cargo.toml");
const manifest = JSON.parse(readFileSync(join(dist, 'manifest.json'), 'utf8'));
manifest.version = version;
// The built manifest too, so a build plugin can't add them behind `scripts/lint chrome`'s back (sc-12557).
if ('web_accessible_resources' in manifest)
  throw new Error('dist/manifest.json lists web_accessible_resources: the own-page guard (FRAME_TREE_WAIT_MS in src/ownedTab.ts) needs a security review first');

function files(dir) {
  return readdirSync(dir).sort().flatMap(name => {
    const path = join(dir, name);
    return statSync(path).isDirectory() ? files(path) : [path];
  });
}

// 1 January 2026, 00:00, in DOS time.
const DOS_TIME = 0;
const DOS_DATE = ((2026 - 1980) << 9) | (1 << 5) | 1;

function zip(out, manifestFor) {
  const locals = [];
  const centrals = [];
  let offset = 0;
  for (const path of files(dist)) {
    const name = Buffer.from(relative(dist, path).split('\\').join('/'));
    // The manifest is this zip's own (its version, and the key or none); every other file as built.
    const data =
      name.toString() === 'manifest.json' ? Buffer.from(`${JSON.stringify(manifestFor, null, 2)}\n`) : readFileSync(path);
    const packed = deflateRawSync(data, { level: 9 });
    const crc = crc32(data);
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt16LE(0x0800, 6); // names are UTF-8
    local.writeUInt16LE(8, 8); // deflate
    local.writeUInt16LE(DOS_TIME, 10);
    local.writeUInt16LE(DOS_DATE, 12);
    local.writeUInt32LE(crc, 14);
    local.writeUInt32LE(packed.length, 18);
    local.writeUInt32LE(data.length, 22);
    local.writeUInt16LE(name.length, 26);
    const central = Buffer.alloc(46);
    central.writeUInt32LE(0x02014b50, 0);
    central.writeUInt16LE(20, 4);
    central.writeUInt16LE(20, 6);
    central.writeUInt16LE(0x0800, 8);
    central.writeUInt16LE(8, 10);
    central.writeUInt16LE(DOS_TIME, 12);
    central.writeUInt16LE(DOS_DATE, 14);
    central.writeUInt32LE(crc, 16);
    central.writeUInt32LE(packed.length, 20);
    central.writeUInt32LE(data.length, 24);
    central.writeUInt16LE(name.length, 28);
    central.writeUInt32LE(offset, 42);
    locals.push(local, name, packed);
    centrals.push(central, name);
    offset += local.length + name.length + packed.length;
  }
  const directory = Buffer.concat(centrals);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(centrals.length / 2, 8);
  end.writeUInt16LE(centrals.length / 2, 10);
  end.writeUInt32LE(directory.length, 12);
  end.writeUInt32LE(offset, 16);
  writeFileSync(out, Buffer.concat([...locals, directory, end]));
  console.log(out);
}

zip(resolve(root, `fleetlayer-chrome-${version}.zip`), manifest);
const store = { ...manifest };
delete store.key;
zip(resolve(root, `fleetlayer-chrome-store-${version}.zip`), store);
