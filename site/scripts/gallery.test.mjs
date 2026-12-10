// The screenshots page leaves out a screen it can't show whole, rather than failing the site's build (sc-12001).
import { test } from "node:test";
import assert from "node:assert/strict";
import { complete } from "../src/gallery.ts";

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
    "iPhone: ios/newsession (no light phone screenshot)",
    "iPhone: ios/recovery-kit-made (no dark phone screenshot)",
  ]);
});

test("a manifest the gallery can't show at all still fails", () => {
  assert.throws(() => complete({ project: { name: "fleetlayer" }, groups: [] }), /no screenshots to show/);
});
