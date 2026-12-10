// The screenshots page leaves out a screen it can't show whole, rather than failing the site's build (sc-12001).
import { test } from "node:test";
import assert from "node:assert/strict";
import { complete, shotUrl, shotUrls } from "../src/gallery.ts";

/** A shot as VisualCI's gallery manifest lists it. */
const shot = (name) => ({
  name,
  platform: "ios-26.2/iphone-17-pro",
  url: `https://app.visualci.com/g/docspring/fleetlayer/${name}.png`,
  width: 1206,
  height: 2622,
  bytes: 1000,
  sha256: "0".repeat(64),
  since: "2026-12-09T21:16:57Z",
});

const manifest = (...names) => ({
  project: { name: "fleetlayer" },
  groups: [
    { name: "iPhone", title: "iPhone", items: names.map(shot) },
    { name: "Web", title: "Web", items: ["overview-light-1440", "overview-dark-1440"].map(shot) },
  ],
});

test("a screen with both themes is kept as it is", () => {
  const m = manifest("ios/usage-light", "ios/usage-dark");
  const { manifest: out, skipped } = complete(m);
  assert.deepEqual(out, m);
  assert.deepEqual(skipped, []);
});

test("a screen with one theme is left out and named, and the rest of its group stays", () => {
  const { manifest: out, skipped } = complete(
    manifest("ios/usage-light", "ios/usage-dark", "ios/newsession-dark", "ios/recovery-kit-made-light"),
  );
  assert.deepEqual(
    out.groups[0].items.map((i) => i.name),
    ["ios/usage-light", "ios/usage-dark"],
  );
  assert.equal(out.groups[1].items.length, 2);
  assert.deepEqual(skipped, [
    "iPhone: ios/newsession (no title and caption)",
    "iPhone: ios/recovery-kit-made (no title and caption)",
  ]);
});

test("a manifest the gallery can't show at all still fails", () => {
  assert.throws(() => complete({ project: { name: "fleetlayer" }, groups: [] }), /no screenshots to show/);
});

// Published screens are for showing the product off: each has its own title and sentence (Nathan, 10 Dec 2026).
test("a screen with no title and caption is left out and named, never shown under its snapshot name", () => {
  const { manifest: out, skipped } = complete(manifest("ios/usage-light", "ios/usage-dark", "ios/join-asked-light", "ios/join-asked-dark"));
  assert.deepEqual(out.groups[0].items.map((i) => i.name), ["ios/usage-light", "ios/usage-dark"]);
  assert.deepEqual(skipped, ["iPhone: ios/join-asked (no title and caption)"]);
});

test("every screen visualci.yml publishes has a title and caption", async () => {
  const { readFileSync } = await import("node:fs");
  const { KNOWN } = await import("../src/gallery.ts");
  const yml = readFileSync(new URL("../../visualci.yml", import.meta.url), "utf8");
  const screens = [...yml.matchAll(/"([^"*]+)-light\*"/g)].map((m) => m[1]);
  assert.ok(screens.length > 20, `found ${screens.length} screens in visualci.yml's gallery`);
  assert.deepEqual(screens.filter((s) => !KNOWN[s]), []);
});

test("the site links a published shot at the manifest's versioned URL", () => {
  const m = manifest("ios/usage-light", "ios/usage-dark");
  m.groups[0].items[0].url += "?v=abc123";
  assert.equal(shotUrl(shotUrls(m), "ios/usage-light"), "https://app.visualci.com/g/docspring/fleetlayer/ios/usage-light.png?v=abc123");
});

test("a shot the gallery doesn't publish fails the build, named", () => {
  const urls = shotUrls(manifest("ios/usage-light", "ios/usage-dark"));
  assert.throws(() => shotUrl(urls, "ios/sessions-light"), /"ios\/sessions-light", which VisualCI's gallery doesn't publish/);
});

test("without the manifest, the bare URL", () => {
  assert.equal(shotUrl(null, "overview-light-1440"), "https://app.visualci.com/g/docspring/fleetlayer/overview-light-1440.png");
});
